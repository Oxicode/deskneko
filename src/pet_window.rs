//! Win32 "layered" window: a 32x32 (x scale) rectangle with per-pixel alpha,
//! always-on-top, out of Alt+Tab and without stealing focus.
//!
//! Drawing uses `UpdateLayeredWindow` with a 32bpp DIB in **premultiplied
//! BGRA** — the only format Windows accepts with `AC_SRC_ALPHA`. The same call
//! positions the window, so there is no `SetWindowPos` in the hot path.
//!
//! Three event sources feed the same state machine (`app::Cat`):
//!  * `WM_TIMER` — the 100 ms tick that moves the cat;
//!  * `WH_MOUSE_LL` — cursor position in real time, with a "wake" so the
//!    cat reacts on the first movement instead of waiting for the next tick;
//!  * `WM_DPICHANGED` — rescales the sprite when entering a monitor with a
//!    different DPI.

use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicIsize, Ordering};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    CreateBitmap, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC,
    GetMonitorInfoW, MonitorFromWindow, ReleaseDC, SelectObject, AC_SRC_ALPHA, AC_SRC_OVER,
    BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS, HBITMAP, HDC, HGDIOBJ,
    MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::HiDpi::{
    GetDpiForSystem, GetDpiForWindow, SetProcessDpiAwarenessContext,
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, ReleaseCapture, SetCapture, UnregisterHotKey, MOD_ALT, MOD_NOREPEAT, MOD_SHIFT,
    MOD_WIN,
};
use windows_sys::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NOTIFYICONDATAW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CallNextHookEx, CreateIconIndirect, CreatePopupMenu, CreateWindowExW,
    DefWindowProcW, DestroyIcon, DestroyMenu, DestroyWindow, DispatchMessageW, GetCursorPos,
    GetMessageW, GetSystemMetrics, GetWindow, GetWindowLongPtrW, GetWindowRect, IsWindowVisible,
    KillTimer, LoadCursorW, LoadIconW, PostMessageW, PostQuitMessage, RegisterClassExW,
    SetForegroundWindow, SetTimer, SetWindowLongPtrW, SetWindowPos, SetWindowsHookExW, ShowWindow,
    TrackPopupMenu, TranslateMessage, UnhookWindowsHookEx, UpdateLayeredWindow, CS_DBLCLKS,
    CS_HREDRAW, CS_VREDRAW, GWLP_USERDATA, GWL_EXSTYLE, GW_HWNDPREV, GW_OWNER, HHOOK, HICON,
    HWND_TOPMOST, ICONINFO, IDC_ARROW, IDI_APPLICATION, MF_CHECKED, MF_POPUP, MF_SEPARATOR,
    MF_STRING, MSG, MSLLHOOKSTRUCT, SM_CXDRAG, SM_CXVIRTUALSCREEN, SM_CYDRAG, SM_CYVIRTUALSCREEN,
    SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER,
    SWP_NOSIZE, SW_HIDE, SW_SHOWNOACTIVATE, TPM_RETURNCMD, TPM_RIGHTBUTTON, ULW_ALPHA, WH_MOUSE_LL,
    WM_APP, WM_CONTEXTMENU, WM_DESTROY, WM_DPICHANGED, WM_HOTKEY, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEMOVE, WM_NULL, WM_RBUTTONUP, WM_TIMER, WNDCLASSEXW, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

use crate::app::{Bounds, Cat, Point, IDLE_STOP_DISTANCE};
use crate::config::{Hotkeys, Options, State};
use crate::desktop::{fullscreen_over, idle_ms, stands_inside, Perch};
use crate::i18n::{Lang, Msg};
use crate::mouse_window::MouseWindow;
use crate::sound::{Player, Sound, MAX_LEVEL};
use crate::sprites::{Anim, Cell, Sheet, CELL, SKINS};

pub const WINDOW_CLASS: &str = "DeskNekoWindow";
const TIMER_ID: usize = 1;
/// Separate, slow timer: only watches whether the cat is still in the topmost band.
const TOPMOST_TIMER_ID: usize = 2;
const TOPMOST_INTERVAL_MS: u32 = 2000;
/// Smooth motion between ticks: walking, falling or riding a window.
const FAST_TIMER_ID: usize = 3;
const FAST_INTERVAL_MS: u32 = 15;
/// The ride goes back to the normal tick after this long without moving.
const RIDE_MS: u128 = 500;
const TRAY_UID: u32 = 1;
/// Without input for this long, the cat naps until somebody is back.
const AWAY_MS: u32 = 5 * 60 * 1000;
/// Feet of the sitting cat, in sheet pixels below the center of the cell.
const FOOT: f64 = 13.0;
/// Dropping the cat this close to a window edge sticks it there.
const SNAP: f64 = 24.0;
/// Slower releases (px/s) just drop the cat; faster ones throw it, up to the
/// limit and with only part of the speed of the hand.
const THROW_MIN: f64 = 500.0;
const THROW_MAX: f64 = 2500.0;
const THROW_FORCE: f64 = 1.0 / 3.0;
/// Only the end of the drag counts for the throw.
const THROW_MS: u128 = 80;

/// Private window messages (above `WM_APP`).
const WM_TRAY: u32 = WM_APP + 1;
const WM_WAKE: u32 = WM_APP + 2;

const HOTKEY_SLEEP: i32 = 1;
const HOTKEY_NEXT_SKIN: i32 = 2;
const HOTKEY_CLICK_THROUGH: i32 = 3;
const HOTKEY_QUIT: i32 = 4;

const ID_SKIN_BASE: u32 = 1000;
const ID_SLEEP: u32 = 2000;
const ID_CLICK_THROUGH: u32 = 2001;
const ID_QUIT: u32 = 2002;
const ID_ROAM: u32 = 2003;
const ID_LANG_BASE: u32 = 3000;
const ID_SOUND_BASE: u32 = 4000;

// --- state shared with the mouse hook --------------------------------------
// The hook is `extern "system"` and runs on the same thread as the window, but
// has no access to `Pet`; these atomics are the cheapest channel (two stores
// per event, no lock) and the callback must stay short.
static HOOK_X: AtomicI32 = AtomicI32::new(0);
static HOOK_Y: AtomicI32 = AtomicI32::new(0);
static HOOK_SEEN: AtomicBool = AtomicBool::new(false);
static HOOK_HWND: AtomicIsize = AtomicIsize::new(0);
/// true when the cat is stopped near the cursor: the next mouse movement
/// fires a single `WM_WAKE` (immediate reaction) and disarms.
static HOOK_ARMED: AtomicBool = AtomicBool::new(false);

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn pixel_side(scale: f64) -> i32 {
    (CELL as f64 * scale).round().max(1.0) as i32
}

struct Drag {
    start_cursor: POINT,
    start_pos: Point,
    was_falling: bool,
    /// Recent cursor positions, for the speed when it is released.
    trail: Vec<(Instant, POINT)>,
}

impl Drag {
    /// A click with a shaky hand, not a drag.
    fn is_click(&self) -> bool {
        let mut now = POINT { x: 0, y: 0 };
        let (dx, dy) = unsafe {
            GetCursorPos(&mut now);
            (GetSystemMetrics(SM_CXDRAG), GetSystemMetrics(SM_CYDRAG))
        };
        (now.x - self.start_cursor.x).abs() <= dx && (now.y - self.start_cursor.y).abs() <= dy
    }

    /// Cursor speed (px/s) at the end of the drag.
    fn speed(&self) -> Point {
        let mut now = POINT { x: 0, y: 0 };
        unsafe { GetCursorPos(&mut now) };
        let recent = |(t, _): &&(Instant, POINT)| t.elapsed().as_millis() < THROW_MS;
        let Some((t, p)) = self.trail.iter().find(recent) else {
            return Point::new(0.0, 0.0);
        };
        let dt = t.elapsed().as_secs_f64().max(0.015);
        let (x, y) = ((now.x - p.x) as f64 / dt, (now.y - p.y) as f64 / dt);
        let limit = (THROW_MAX / x.hypot(y).max(1.0)).min(1.0);
        Point::new(x * limit, y * limit)
    }
}

struct Pet {
    hwnd: HWND,
    hdc_screen: HDC,
    hdc_mem: HDC,
    bitmap: HBITMAP,
    old_bitmap: HGDIOBJ,
    bits: *mut u8,
    pixel_count: usize,
    side: i32,
    scale: f64,
    base_speed: f64,
    interval_ms: u32,
    sheet: Sheet,
    cat: Cat,
    perch: Option<Perch>,
    /// Only exists while there is a mouse to chase.
    mouse_window: Option<MouseWindow>,
    /// Cell and position on screen; `None` when the pixels are out of date.
    drawn: Option<(Cell, i32, i32)>,
    /// Where the step being shown started, and when.
    glide: Option<(Point, Instant)>,
    /// Last step of the fast timer, while it runs.
    fast: Option<Instant>,
    /// Last time the window under the cat moved.
    ride: Option<Instant>,
    /// Out of the way of a full screen video or game.
    hidden: bool,
    state: State,
    player: Player,
    click_through: bool,
    /// Explicit `--scale`: ignores `WM_DPICHANGED` (the user asked for a fixed size).
    scale_pinned: bool,
    /// `TrackPopupMenu` is running (the z-order watchdog stays quiet).
    menu_open: bool,
    drag: Option<Drag>,
    tray_icon: HICON,
    tray_icon_owned: bool,
    tray_visible: bool,
    hook: HHOOK,
}

impl Pet {
    fn bounds(&self) -> Bounds {
        let half = self.side as f64 / 2.0;
        if self.cat.roam {
            // Stay on one monitor: with several, the virtual screen can have
            // areas that no monitor shows.
            unsafe {
                let mut info: MONITORINFO = zeroed();
                info.cbSize = size_of::<MONITORINFO>() as u32;
                let monitor = MonitorFromWindow(self.hwnd, MONITOR_DEFAULTTONEAREST);
                if GetMonitorInfoW(monitor, &mut info) != 0 {
                    return Bounds {
                        min_x: info.rcWork.left as f64 + half,
                        min_y: info.rcWork.top as f64 + half,
                        max_x: info.rcWork.right as f64 - half,
                        max_y: info.rcWork.bottom as f64 - half,
                    };
                }
            }
        }
        unsafe {
            let (vx, vy) = (
                GetSystemMetrics(SM_XVIRTUALSCREEN),
                GetSystemMetrics(SM_YVIRTUALSCREEN),
            );
            let (vw, vh) = (
                GetSystemMetrics(SM_CXVIRTUALSCREEN),
                GetSystemMetrics(SM_CYVIRTUALSCREEN),
            );
            Bounds {
                min_x: vx as f64 + half,
                min_y: vy as f64 + half,
                max_x: (vx + vw) as f64 - half,
                max_y: (vy + vh) as f64 - half,
            }
        }
    }

    /// Shows the cat as it is now. Most ticks change nothing (it sits or
    /// sleeps), so only what is different is redrawn.
    fn render(&mut self) {
        let (cell, at) = (self.cat.cell, corner(self.shown(), self.side));
        let now = (cell, at.x, at.y);
        if self.drawn == Some(now) {
            return;
        }
        if self.drawn.is_some_and(|(drawn, ..)| drawn == cell) {
            unsafe { move_to(self.hwnd, at) };
        } else {
            let out = unsafe { std::slice::from_raw_parts_mut(self.bits, self.pixel_count) };
            self.sheet.blit(cell, self.scale, out);
            unsafe { present(self.hwnd, self.hdc_screen, self.hdc_mem, self.side, at) };
        }
        self.drawn = Some(now);
    }

    /// How much of the last step has been shown, from 0 to 1.
    fn progress(&self) -> f64 {
        self.glide.map_or(1.0, |(_, start)| {
            (start.elapsed().as_secs_f64() * 1000.0 / self.interval_ms as f64).min(1.0)
        })
    }

    /// Position on screen: slides from the previous step to `cat.pos`.
    fn shown(&self) -> Point {
        let (to, t) = (self.cat.pos, self.progress());
        match self.glide {
            Some((from, _)) => {
                Point::new(from.x + (to.x - from.x) * t, from.y + (to.y - from.y) * t)
            }
            None => to,
        }
    }

    fn glide_from(&mut self, from: Point) {
        self.glide = Some((from, Instant::now()));
        self.start_fast_timer();
    }

    /// The hook makes Windows call us on every mouse movement: it is only
    /// worth it while the cat chases the cursor.
    fn update_hook(&mut self) {
        unsafe {
            if self.cat.roam && !self.hook.is_null() {
                UnhookWindowsHookEx(self.hook);
                self.hook = null_mut();
                HOOK_SEEN.store(false, Ordering::Relaxed);
            } else if !self.cat.roam && self.hook.is_null() {
                let module = GetModuleHandleW(null());
                self.hook = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook), module, 0);
                if self.hook.is_null() {
                    eprintln!("deskneko: {}", self.text(&Msg::HookUnavailable));
                }
            }
        }
    }

    /// Z-order watchdog. Other apps (borderless "fullscreen" windows, explorer
    /// restarting, the shell raising the focused window) sometimes reorder the
    /// top band and the cat ends up behind normal windows.
    ///
    /// Only reapplies `HWND_TOPMOST` when there is a reason: the `WS_EX_TOPMOST`
    /// style is gone, or a **normal** window sits in front covering the sprite.
    /// Windows that genuinely are topmost (Task Manager, menus, tooltips) and
    /// owned popups (menus, dialogs) are respected — no fighting.
    fn keep_on_top(&mut self) {
        if self.menu_open {
            return;
        }
        let hide = self.cat.roam && fullscreen_over(self.hwnd);
        if hide != self.hidden {
            self.hidden = hide;
            unsafe {
                if hide {
                    // Nothing to do until the video or game ends.
                    KillTimer(self.hwnd, TIMER_ID);
                    self.cat.prey = None;
                    self.mouse_window = None;
                    ShowWindow(self.hwnd, SW_HIDE);
                } else {
                    SetTimer(self.hwnd, TIMER_ID, self.interval_ms, None);
                    ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
                }
            }
        }
        unsafe {
            let ex = GetWindowLongPtrW(self.hwnd, GWL_EXSTYLE) as u32;
            if ex & WS_EX_TOPMOST == 0 || self.covered_by_normal_window() {
                SetWindowPos(
                    self.hwnd,
                    HWND_TOPMOST,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
                );
            }
        }
    }

    /// Is there any normal, unowned, visible window in front of the cat that
    /// touches the sprite rectangle?
    fn covered_by_normal_window(&self) -> bool {
        unsafe {
            let mut cat: RECT = zeroed();
            if GetWindowRect(self.hwnd, &mut cat) == 0 {
                return false;
            }

            let mut above = GetWindow(self.hwnd, GW_HWNDPREV);
            for _ in 0..256 {
                if above.is_null() {
                    return false;
                }
                let ex = GetWindowLongPtrW(above, GWL_EXSTYLE) as u32;
                let owned = !GetWindow(above, GW_OWNER).is_null();
                if ex & WS_EX_TOPMOST == 0 && !owned && IsWindowVisible(above) != 0 {
                    let mut r: RECT = zeroed();
                    let overlaps = GetWindowRect(above, &mut r) != 0
                        && r.left < cat.right
                        && cat.left < r.right
                        && r.top < cat.bottom
                        && cat.top < r.bottom;
                    if overlaps {
                        return true;
                    }
                }
                above = GetWindow(above, GW_HWNDPREV);
            }
        }
        false
    }

    /// Cursor position: hook when it is active, `GetCursorPos` as fallback
    /// (hook refused by the system or no event received yet).
    fn cursor(&self) -> Point {
        if !self.hook.is_null() && HOOK_SEEN.load(Ordering::Relaxed) {
            Point::new(
                HOOK_X.load(Ordering::Relaxed) as f64,
                HOOK_Y.load(Ordering::Relaxed) as f64,
            )
        } else {
            let mut cursor = POINT { x: 0, y: 0 };
            if unsafe { GetCursorPos(&mut cursor) } == 0 {
                return self.cat.mouse;
            }
            Point::new(cursor.x as f64, cursor.y as f64)
        }
    }

    fn tick(&mut self) {
        if !self.cat.force_sleep && !self.cat.roam {
            self.cat.mouse = self.cursor();
        }
        let bounds = self.bounds();
        self.cat.set_away(idle_ms() > AWAY_MS);
        self.update_perch(bounds);
        let (from, before) = (self.shown(), self.cat.pos);
        self.cat.tick(bounds);
        if self.cat.roam && (self.cat.pos != before || self.cat.prey.is_some()) {
            self.glide_from(from);
        }
        self.show_mouse();
        if let Some(sound) = self.cat.sound.take() {
            self.player.play(sound, self.state.sound);
        }
        self.render();

        // Arm the immediate reaction when the cat is stopped next to the cursor.
        let dx = self.cat.pos.x - self.cat.mouse.x;
        let dy = self.cat.pos.y - self.cat.mouse.y;
        let close = (dx * dx + dy * dy).sqrt() < IDLE_STOP_DISTANCE;
        HOOK_ARMED.store(close && !self.hook.is_null(), Ordering::Relaxed);
    }

    /// Looks for a window when the cat wants to climb one, and keeps the
    /// target on it if the window moves.
    fn update_perch(&mut self, bounds: Bounds) {
        if !self.cat.roam {
            return;
        }
        let foot = FOOT * self.scale;
        let spot_of = |perch: Perch| {
            perch
                .spot()
                .filter(|p| stands_inside(*p, foot, bounds))
                .map(|p| Point::new(p.x as f64, p.y as f64 - foot))
        };
        if std::mem::take(&mut self.cat.seek_perch) {
            let random = self.cat.random();
            // Already on a window: walk along it, or stay if that spot is no good.
            let next = if self.cat.perched {
                self.perch.and_then(|p| p.elsewhere(random))
            } else {
                Perch::find(bounds, foot, random)
            };
            if let Some((perch, spot)) = next.and_then(|p| Some((p, spot_of(p)?))) {
                self.perch = Some(perch);
                self.cat.mouse = spot;
                self.cat.perched = true;
            }
        }
        if self.cat.perched {
            let spot = self.perch.and_then(spot_of);
            let before = self.cat.pos;
            self.cat.set_perch(spot);
            if self.cat.pos != before {
                self.glide = None;
                self.ride = Some(Instant::now());
            }
            if self.cat.falling.is_some() {
                self.glide = None;
                self.start_fast_timer();
            } else if self.cat.pos != before {
                self.start_fast_timer();
            }
        }
    }

    fn start_fast_timer(&mut self) {
        if self.fast.is_none() {
            self.fast = Some(Instant::now());
            unsafe { SetTimer(self.hwnd, FAST_TIMER_ID, FAST_INTERVAL_MS, None) };
        }
    }

    fn on_fast_timer(&mut self) {
        // A message posted before the timer was stopped can still arrive.
        let Some(last) = self.fast else {
            return;
        };
        self.fast = Some(Instant::now());
        let riding = self.ride.is_some_and(|t| t.elapsed().as_millis() < RIDE_MS);
        let bounds = self.bounds();
        if self.cat.falling.is_some() {
            let feet = self.feet();
            let dt = last.elapsed().as_secs_f64().min(0.05);
            self.cat.fall_step(dt, self.scale, bounds);
            if !self.land_between(feet, self.feet(), bounds) && self.cat.pos.y >= bounds.max_y {
                let floor = Point::new(self.cat.pos.x, bounds.max_y);
                self.cat.land(floor, false);
            }
        } else if riding && self.cat.perched && !self.cat.seek_perch {
            self.update_perch(bounds);
        }
        if self.progress() >= 1.0 {
            self.glide = None;
        }
        self.show_mouse();
        self.render();

        if self.cat.falling.is_none() && self.glide.is_none() && !riding {
            self.fast = None;
            unsafe { KillTimer(self.hwnd, FAST_TIMER_ID) };
        }
    }

    fn feet(&self) -> f64 {
        self.cat.pos.y + FOOT * self.scale
    }

    /// Leaves the cat on the first window edge between two heights of its feet.
    fn land_between(&mut self, from: f64, to: f64, bounds: Bounds) -> bool {
        let foot = FOOT * self.scale;
        let reach = self.side as f64 / 2.0;
        let Some((perch, spot)) = Perch::below(self.cat.pos.x, from, to, reach) else {
            return false;
        };
        if !stands_inside(spot, foot, bounds) {
            return false;
        }
        self.perch = Some(perch);
        let at = Point::new(spot.x as f64, spot.y as f64 - foot);
        self.cat.land(at, true);
        true
    }

    fn show_mouse(&mut self) {
        let Some(prey) = self.cat.prey_at(self.progress()) else {
            self.mouse_window = None;
            return;
        };
        if self.mouse_window.is_none() {
            self.mouse_window = MouseWindow::new(self.scale);
        }
        if let Some(window) = self.mouse_window.as_mut() {
            window.show(&prey);
        }
    }

    fn on_timer(&mut self) {
        self.tick();
    }

    /// Mouse moved while the cat was fast asleep: one step now and the timer
    /// restarts the count, keeping the 10 px per tick cadence.
    fn on_wake(&mut self) {
        self.tick();
        unsafe {
            SetTimer(self.hwnd, TIMER_ID, self.interval_ms, None);
        }
    }

    fn on_lbutton_down(&mut self) {
        let mut cursor = POINT { x: 0, y: 0 };
        unsafe {
            GetCursorPos(&mut cursor);
            SetCapture(self.hwnd);
        }
        // Grab it where it is seen, not where the step ends.
        self.cat.pos = self.shown();
        self.glide = None;
        self.drag = Some(Drag {
            start_cursor: cursor,
            start_pos: self.cat.pos,
            was_falling: self.cat.falling.is_some(),
            trail: vec![(Instant::now(), cursor)],
        });
        self.cat.begin_grab();
        self.render();
    }

    fn on_mouse_move(&mut self) {
        let Some(drag) = self.drag.as_mut() else {
            return;
        };
        let mut cursor = POINT { x: 0, y: 0 };
        unsafe { GetCursorPos(&mut cursor) };
        drag.trail
            .retain(|(t, _)| t.elapsed().as_millis() < THROW_MS);
        drag.trail.push((Instant::now(), cursor));

        let dx = (cursor.x - drag.start_cursor.x) as f64;
        let dy = (cursor.y - drag.start_cursor.y) as f64;
        self.cat.pos = Point::new(drag.start_pos.x + dx, drag.start_pos.y + dy);
        self.cat.grab_sprite(dx, dy);
        self.render();
    }

    fn on_lbutton_up(&mut self) {
        let Some(drag) = self.drag.take() else {
            return;
        };
        unsafe { ReleaseCapture() };

        // Do not let the cat be "forgotten" outside the visible area.
        let b = self.bounds();
        self.cat.pos.x = self.cat.pos.x.clamp(b.min_x, b.max_x);
        self.cat.pos.y = self.cat.pos.y.clamp(b.min_y, b.max_y);
        self.cat.end_grab();
        if self.cat.roam {
            self.let_go(&drag, b);
        }
        self.render();
    }

    /// Released while roaming: sticks to a window edge nearby, or else falls.
    /// After a plain click it goes on where it was.
    fn let_go(&mut self, drag: &Drag, bounds: Bounds) {
        let click = drag.is_click();
        let mut speed = Point::new(0.0, 0.0);
        let mut snap = SNAP * self.scale;
        if click {
            self.cat.land(drag.start_pos, false);
            snap = 1.0;
        } else {
            let thrown = drag.speed();
            if thrown.x.hypot(thrown.y) > THROW_MIN {
                speed = Point::new(thrown.x * THROW_FORCE, thrown.y * THROW_FORCE);
                snap = 0.0;
            }
        }
        let (feet, from) = (self.feet(), self.cat.pos);
        if snap > 0.0 && self.land_between(feet - snap, feet + snap, bounds) {
            self.glide_from(from);
            return;
        }
        if !click || drag.was_falling {
            self.cat.fall(speed);
            self.start_fast_timer();
        }
    }

    fn on_double_click(&mut self) {
        // The WM_LBUTTONDOWN of the first click already started a drag.
        if self.drag.take().is_some() {
            unsafe { ReleaseCapture() };
            self.cat.end_grab();
        }
        self.toggle_sleep();
    }

    fn save_state(&self) {
        let state = State {
            skin: self.state.skin.clone(),
            click_through: self.click_through,
            roam: self.cat.roam,
            sound: self.state.sound,
            lang: self.state.lang,
        };
        if let Err(error) = state.save() {
            let path = State::path()
                .map(|p| p.display().to_string())
                .unwrap_or_default();
            eprintln!(
                "deskneko: {}",
                Msg::StateSaveFailed {
                    path,
                    error: error.to_string(),
                }
                .text(self.state.lang)
            );
        }
    }

    fn text(&self, msg: &Msg) -> String {
        msg.text(self.state.lang)
    }

    fn set_language(&mut self, lang: Lang) {
        if self.state.lang == lang {
            return;
        }
        self.state.lang = lang;
        self.save_state();
        self.update_tray_tip();
    }

    fn set_skin(&mut self, skin: &str) {
        if self.state.skin == skin {
            return;
        }
        match Sheet::load(skin) {
            Ok(sheet) => {
                self.sheet = sheet;
                self.drawn = None;
                self.state.skin = skin.to_string();
                self.save_state();
                self.render();
            }
            Err(err) => eprintln!("deskneko: {err}"),
        }
    }

    fn next_skin(&mut self) {
        let idx = SKINS
            .iter()
            .position(|(id, _)| *id == self.state.skin)
            .unwrap_or(0);
        let next = SKINS[(idx + 1) % SKINS.len()].0;
        self.set_skin(next);
    }

    fn toggle_click_through(&mut self) {
        self.click_through = !self.click_through;
        unsafe {
            let ex = GetWindowLongPtrW(self.hwnd, GWL_EXSTYLE) as u32;
            let ex = if self.click_through {
                ex | WS_EX_TRANSPARENT
            } else {
                ex & !WS_EX_TRANSPARENT
            };
            SetWindowLongPtrW(self.hwnd, GWL_EXSTYLE, ex as isize);
        }
        self.save_state();
    }

    fn toggle_roam(&mut self) {
        self.cat.toggle_roam();
        self.update_hook();
        self.save_state();
    }

    /// Also plays a meow, so the chosen level can be heard.
    fn set_sound(&mut self, level: u8) {
        self.state.sound = level;
        self.player.play(Sound::Meow, level);
        self.save_state();
    }

    fn toggle_sleep(&mut self) {
        self.cat.toggle_sleep();
        if self.cat.roam && self.cat.force_sleep && !self.cat.perched {
            // Asleep halfway along a window edge: still on that window.
            let (feet, bounds) = (self.feet(), self.bounds());
            if self.cat.falling.is_none() {
                self.land_between(feet - 1.0, feet + 1.0, bounds);
            }
        }
        self.render();
    }

    fn on_hotkey(&mut self, id: i32) {
        match id {
            HOTKEY_SLEEP => self.toggle_sleep(),
            HOTKEY_NEXT_SKIN => self.next_skin(),
            HOTKEY_CLICK_THROUGH => self.toggle_click_through(),
            HOTKEY_QUIT => unsafe {
                DestroyWindow(self.hwnd);
            },
            _ => {}
        }
    }

    /// New DPI (monitor with a different scale): recreates the DIB at the right
    /// size and readjusts the speed, keeping the sprite's proportions.
    fn on_dpi_changed(&mut self, dpi: u32) {
        if self.scale_pinned {
            return;
        }
        let new_scale = (dpi as f64 / 96.0).clamp(1.0, 3.0);
        if (new_scale - self.scale).abs() < 0.01 {
            return;
        }

        let side = pixel_side(new_scale);

        unsafe {
            // Create the new DIB before touching the current one: if it fails, nothing changes.
            let Some((bitmap, bits)) = make_dib(self.hdc_screen, side) else {
                eprintln!("deskneko: {}", self.text(&Msg::DibRecreateFailed { dpi }));
                return;
            };
            let previous = SelectObject(self.hdc_mem, bitmap);
            DeleteObject(previous);
            self.bitmap = bitmap;
            self.bits = bits;
        }
        self.drawn = None;

        self.side = side;
        self.pixel_count = (side as usize) * (side as usize) * 4;
        self.scale = new_scale;
        self.cat.speed = self.base_speed * new_scale;

        let b = self.bounds();
        self.cat.pos.x = self.cat.pos.x.clamp(b.min_x, b.max_x);
        self.cat.pos.y = self.cat.pos.y.clamp(b.min_y, b.max_y);
        if self.cat.force_sleep {
            self.cat.mouse = self.cat.pos;
        }
        self.render();
    }

    // --- tray --------------------------------------------------------------

    fn build_menu(&self) -> windows_sys::Win32::UI::WindowsAndMessaging::HMENU {
        unsafe {
            let menu = CreatePopupMenu();
            if menu.is_null() {
                return menu;
            }

            for (i, (id, name)) in SKINS.iter().enumerate() {
                let text = wide(name);
                let flags = MF_STRING
                    | if self.state.skin == *id {
                        MF_CHECKED
                    } else {
                        0
                    };
                AppendMenuW(menu, flags, ID_SKIN_BASE as usize + i, text.as_ptr());
            }
            AppendMenuW(menu, MF_SEPARATOR, 0, null());

            let sleep_label = if self.cat.force_sleep {
                Msg::MenuWake
            } else {
                Msg::MenuSleep
            };
            let sleep_text = wide(&sleep_label.text(self.state.lang));
            AppendMenuW(menu, MF_STRING, ID_SLEEP as usize, sleep_text.as_ptr());

            let click_text = wide(&Msg::MenuClickThrough.text(self.state.lang));
            let flags = MF_STRING | if self.click_through { MF_CHECKED } else { 0 };
            AppendMenuW(menu, flags, ID_CLICK_THROUGH as usize, click_text.as_ptr());

            let roam_text = wide(&Msg::MenuRoam.text(self.state.lang));
            let flags = MF_STRING | if self.cat.roam { MF_CHECKED } else { 0 };
            AppendMenuW(menu, flags, ID_ROAM as usize, roam_text.as_ptr());

            AppendMenuW(menu, MF_SEPARATOR, 0, null());

            let sound_menu = CreatePopupMenu();
            if !sound_menu.is_null() {
                for level in 0..=MAX_LEVEL {
                    let text = if level == 0 {
                        Msg::MenuSoundOff.text(self.state.lang)
                    } else {
                        level.to_string()
                    };
                    let flags = MF_STRING
                        | if self.state.sound == level {
                            MF_CHECKED
                        } else {
                            0
                        };
                    let id = ID_SOUND_BASE as usize + level as usize;
                    AppendMenuW(sound_menu, flags, id, wide(&text).as_ptr());
                }
                let sound_label = wide(&Msg::MenuSound.text(self.state.lang));
                AppendMenuW(menu, MF_POPUP, sound_menu as usize, sound_label.as_ptr());
            }

            // Language submenu: each language appears in its own language.
            let lang_menu = CreatePopupMenu();
            if !lang_menu.is_null() {
                for (i, lang) in Lang::ALL.iter().enumerate() {
                    let text = wide(lang.native_name());
                    let flags = MF_STRING
                        | if self.state.lang == *lang {
                            MF_CHECKED
                        } else {
                            0
                        };
                    AppendMenuW(lang_menu, flags, ID_LANG_BASE as usize + i, text.as_ptr());
                }
                let lang_label = wide(&Msg::MenuLanguage.text(self.state.lang));
                AppendMenuW(menu, MF_POPUP, lang_menu as usize, lang_label.as_ptr());
            }

            AppendMenuW(menu, MF_SEPARATOR, 0, null());
            let quit_text = wide(&Msg::MenuQuit.text(self.state.lang));
            AppendMenuW(menu, MF_STRING, ID_QUIT as usize, quit_text.as_ptr());

            menu
        }
    }

    fn show_menu_at(&mut self, pt: POINT) {
        unsafe {
            let menu = self.build_menu();
            if menu.is_null() {
                return;
            }
            // Without this the menu does not close when clicking outside (Win32 behavior).
            SetForegroundWindow(self.hwnd);

            // The z-order watchdog processes WM_TIMER during the menu's modal
            // loop; it must stay quiet while the menu is open.
            self.menu_open = true;
            let cmd = TrackPopupMenu(
                menu,
                TPM_RETURNCMD | TPM_RIGHTBUTTON,
                pt.x,
                pt.y,
                0,
                self.hwnd,
                null(),
            ) as u32;
            self.menu_open = false;
            DestroyMenu(menu);
            PostMessageW(self.hwnd, WM_NULL, 0, 0);

            // May destroy the window (Quit): do not touch `self` afterwards.
            self.handle_command(cmd);
        }
    }

    /// Tray menu (the cat itself does not open a menu on right-click).
    fn on_rbutton_up(&mut self) {
        let mut pt = POINT { x: 0, y: 0 };
        unsafe { GetCursorPos(&mut pt) };
        self.show_menu_at(pt);
    }

    fn on_tray_event(&mut self, event: u32) {
        match event {
            WM_RBUTTONUP | WM_CONTEXTMENU => self.on_rbutton_up(),
            WM_LBUTTONDBLCLK => self.toggle_sleep(),
            _ => {}
        }
    }

    fn handle_command(&mut self, cmd: u32) {
        match cmd {
            0 => {}
            ID_SLEEP => self.toggle_sleep(),
            ID_CLICK_THROUGH => self.toggle_click_through(),
            ID_ROAM => self.toggle_roam(),
            ID_QUIT => unsafe {
                DestroyWindow(self.hwnd);
            },
            id if (ID_SKIN_BASE..ID_SKIN_BASE + SKINS.len() as u32).contains(&id) => {
                let skin = SKINS[(id - ID_SKIN_BASE) as usize].0;
                self.set_skin(skin);
            }
            id if (ID_SOUND_BASE..=ID_SOUND_BASE + MAX_LEVEL as u32).contains(&id) => {
                self.set_sound((id - ID_SOUND_BASE) as u8);
            }
            id if (ID_LANG_BASE..ID_LANG_BASE + Lang::ALL.len() as u32).contains(&id) => {
                let lang = Lang::ALL[(id - ID_LANG_BASE) as usize];
                self.set_language(lang);
            }
            _ => {}
        }
    }

    fn add_tray_icon(&mut self) {
        unsafe {
            let icon = match make_icon(&self.sheet) {
                Some(icon) => {
                    self.tray_icon_owned = true;
                    icon
                }
                None => LoadIconW(null_mut(), IDI_APPLICATION),
            };
            if icon.is_null() {
                return;
            }
            self.tray_icon = icon;

            let mut nid: NOTIFYICONDATAW = zeroed();
            nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
            nid.hWnd = self.hwnd;
            nid.uID = TRAY_UID;
            nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
            nid.uCallbackMessage = WM_TRAY;
            nid.hIcon = icon;

            let tip = wide(&self.text(&Msg::TrayTip));
            for (slot, unit) in nid.szTip.iter_mut().zip(tip.iter()) {
                *slot = *unit;
            }

            self.tray_visible = Shell_NotifyIconW(NIM_ADD, &nid) != 0;
        }
    }

    fn update_tray_tip(&mut self) {
        if !self.tray_visible {
            return;
        }
        unsafe {
            let mut nid: NOTIFYICONDATAW = zeroed();
            nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
            nid.hWnd = self.hwnd;
            nid.uID = TRAY_UID;
            nid.uFlags = NIF_TIP;
            let tip = wide(&self.text(&Msg::TrayTip));
            for (slot, unit) in nid.szTip.iter_mut().zip(tip.iter()) {
                *slot = *unit;
            }
            Shell_NotifyIconW(NIM_MODIFY, &nid);
        }
    }

    unsafe fn cleanup(&mut self) {
        if !self.hook.is_null() {
            UnhookWindowsHookEx(self.hook);
            self.hook = null_mut();
        }
        if self.tray_visible {
            let mut nid: NOTIFYICONDATAW = zeroed();
            nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
            nid.hWnd = self.hwnd;
            nid.uID = TRAY_UID;
            Shell_NotifyIconW(NIM_DELETE, &nid);
            self.tray_visible = false;
        }
        if self.tray_icon_owned && !self.tray_icon.is_null() {
            DestroyIcon(self.tray_icon);
        }

        for id in [
            HOTKEY_SLEEP,
            HOTKEY_NEXT_SKIN,
            HOTKEY_CLICK_THROUGH,
            HOTKEY_QUIT,
        ] {
            UnregisterHotKey(self.hwnd, id);
        }
        KillTimer(self.hwnd, TIMER_ID);
        KillTimer(self.hwnd, TOPMOST_TIMER_ID);
        KillTimer(self.hwnd, FAST_TIMER_ID);
        SelectObject(self.hdc_mem, self.old_bitmap);
        DeleteObject(self.bitmap);
        DeleteDC(self.hdc_mem);
        ReleaseDC(null_mut(), self.hdc_screen);
    }
}

/// Top-left corner of a square window of `side` pixels around `center`.
pub fn corner(center: Point, side: i32) -> POINT {
    let half = side as f64 / 2.0;
    POINT {
        x: (center.x - half).round() as i32,
        y: (center.y - half).round() as i32,
    }
}

/// Moves a layered window without drawing it again.
pub unsafe fn move_to(hwnd: HWND, at: POINT) {
    let (screen, mem) = (null_mut(), null_mut());
    UpdateLayeredWindow(hwnd, screen, &at, null(), mem, null(), 0, null(), 0);
}

/// Pushes `hdc_mem` to a layered window with its top-left corner at `at`.
pub unsafe fn present(hwnd: HWND, hdc_screen: HDC, hdc_mem: HDC, side: i32, at: POINT) {
    let size = SIZE { cx: side, cy: side };
    let src = POINT { x: 0, y: 0 };
    let blend = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: 255,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };
    UpdateLayeredWindow(
        hwnd, hdc_screen, &at, &size, hdc_mem, &src, 0, &blend, ULW_ALPHA,
    );
}

/// Creates a top-down 32bpp DIB (still **not selected** into any DC).
pub unsafe fn make_dib(dc_for_creation: HDC, side: i32) -> Option<(HBITMAP, *mut u8)> {
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: side,
            biHeight: -side, // negativo = top-down
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..zeroed()
        },
        ..zeroed()
    };

    let mut bits: *mut c_void = null_mut();
    let bitmap = CreateDIBSection(
        dc_for_creation,
        &bmi,
        DIB_RGB_COLORS,
        &mut bits,
        null_mut(),
        0,
    );
    if bitmap.is_null() || bits.is_null() {
        return None;
    }

    Some((bitmap, bits as *mut u8))
}

/// Tray icon generated from the `idle` sprite (not a generic icon).
unsafe fn make_icon(sheet: &Sheet) -> Option<HICON> {
    let side = CELL as i32;

    let hdc_screen = GetDC(null_mut());
    if hdc_screen.is_null() {
        return None;
    }

    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: side,
            biHeight: -side,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..zeroed()
        },
        ..zeroed()
    };

    let mut bits: *mut c_void = null_mut();
    let color = CreateDIBSection(hdc_screen, &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
    ReleaseDC(null_mut(), hdc_screen);

    if color.is_null() || bits.is_null() {
        return None;
    }

    // Straight RGBA -> straight BGRA (icons do not use premultiplied alpha).
    let rgba = sheet.cell_rgba(Anim::Idle.cells()[0]);
    let dst = std::slice::from_raw_parts_mut(bits as *mut u8, rgba.len());
    for (src, out) in rgba
        .as_chunks::<4>()
        .0
        .iter()
        .zip(dst.as_chunks_mut::<4>().0.iter_mut())
    {
        out[0] = src[2];
        out[1] = src[1];
        out[2] = src[0];
        out[3] = src[3];
    }

    let mask = CreateBitmap(side, side, 1, 1, null());
    let info = ICONINFO {
        fIcon: 1,
        xHotspot: 0,
        yHotspot: 0,
        hbmMask: mask,
        hbmColor: color,
    };
    let icon = CreateIconIndirect(&info);

    DeleteObject(color);
    if !mask.is_null() {
        DeleteObject(mask);
    }

    if icon.is_null() {
        None
    } else {
        Some(icon)
    }
}

/// Low-level mouse hook: stores the position and, if the cat is stopped,
/// wakes it once so it reacts on the first movement.
unsafe extern "system" fn mouse_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 && wparam as u32 == WM_MOUSEMOVE && lparam != 0 {
        let info = &*(lparam as *const MSLLHOOKSTRUCT);
        HOOK_X.store(info.pt.x, Ordering::Relaxed);
        HOOK_Y.store(info.pt.y, Ordering::Relaxed);
        HOOK_SEEN.store(true, Ordering::Relaxed);

        if HOOK_ARMED.swap(false, Ordering::Relaxed) {
            let hwnd = HOOK_HWND.load(Ordering::Relaxed) as HWND;
            if !hwnd.is_null() {
                PostMessageW(hwnd, WM_WAKE, 0, 0);
            }
        }
    }
    CallNextHookEx(null_mut(), code, wparam, lparam)
}

unsafe fn pet_from(hwnd: HWND) -> Option<&'static mut Pet> {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Pet;
    if ptr.is_null() {
        None
    } else {
        Some(&mut *ptr)
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let Some(pet) = pet_from(hwnd) else {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    };

    match msg {
        WM_TIMER => {
            if wparam == TIMER_ID {
                pet.on_timer();
            } else if wparam == FAST_TIMER_ID {
                pet.on_fast_timer();
            } else if wparam == TOPMOST_TIMER_ID {
                pet.keep_on_top();
            }
            0
        }
        WM_WAKE => {
            pet.on_wake();
            0
        }
        WM_TRAY => {
            pet.on_tray_event(lparam as u32);
            0
        }
        WM_DPICHANGED => {
            // LOWORD(wParam) = new DPI. We ignore the suggested rectangle:
            // `UpdateLayeredWindow` positions the window.
            pet.on_dpi_changed((wparam as u32) & 0xFFFF);
            0
        }
        WM_LBUTTONDOWN => {
            pet.on_lbutton_down();
            0
        }
        WM_MOUSEMOVE => {
            pet.on_mouse_move();
            0
        }
        WM_LBUTTONUP => {
            pet.on_lbutton_up();
            0
        }
        WM_LBUTTONDBLCLK => {
            pet.on_double_click();
            0
        }
        // Right-click on the cat opens no menu: the menu lives only in the tray.
        WM_HOTKEY => {
            pet.on_hotkey(wparam as i32);
            0
        }
        WM_DESTROY => {
            pet.cleanup();
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            HOOK_HWND.store(0, Ordering::Relaxed);
            HOOK_ARMED.store(false, Ordering::Relaxed);
            drop(Box::from_raw(pet as *mut Pet));
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn default_scale() -> f64 {
    let dpi = GetDpiForSystem();
    if dpi == 0 {
        1.0
    } else {
        (dpi as f64 / 96.0).clamp(1.0, 3.0)
    }
}

pub fn run(options: Options) -> Result<(), String> {
    unsafe {
        if SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) == 0 {
            // Windows older than 1703: continue without the v2 context.
        }

        let scale = options.scale.unwrap_or_else(|| default_scale());
        let side = pixel_side(scale);

        let hinstance = GetModuleHandleW(null());
        let class_name = wide(WINDOW_CLASS);

        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW | CS_DBLCLKS,
            lpfnWndProc: Some(wndproc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinstance,
            hIcon: null_mut(),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: null_mut(),
            lpszMenuName: null(),
            lpszClassName: class_name.as_ptr(),
            hIconSm: null_mut(),
        };
        let lang = options.lang;

        if RegisterClassExW(&wc) == 0 {
            return Err(Msg::ErrRegisterClass.text(lang));
        }

        let hdc_screen = GetDC(null_mut());
        if hdc_screen.is_null() {
            return Err(Msg::ErrGetDc.text(lang));
        }

        let hdc_mem = CreateCompatibleDC(hdc_screen);
        if hdc_mem.is_null() {
            ReleaseDC(null_mut(), hdc_screen);
            return Err(Msg::ErrCreateCompatibleDc.text(lang));
        }

        let Some((bitmap, bits)) = make_dib(hdc_screen, side) else {
            DeleteDC(hdc_mem);
            ReleaseDC(null_mut(), hdc_screen);
            return Err(Msg::ErrCreateDibSection.text(lang));
        };
        let old_bitmap = SelectObject(hdc_mem, bitmap);

        let mut ex_style = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        if options.click_through {
            ex_style |= WS_EX_TRANSPARENT;
        }

        let start = Point::new(400.0, 300.0);
        let half = side as f64 / 2.0;

        let hwnd = CreateWindowExW(
            ex_style,
            class_name.as_ptr(),
            wide("deskneko").as_ptr(),
            WS_POPUP,
            (start.x - half) as i32,
            (start.y - half) as i32,
            side,
            side,
            null_mut(),
            null_mut(),
            hinstance,
            null(),
        );
        if hwnd.is_null() {
            SelectObject(hdc_mem, old_bitmap);
            DeleteObject(bitmap);
            DeleteDC(hdc_mem);
            ReleaseDC(null_mut(), hdc_screen);
            return Err(Msg::ErrCreateWindow.text(lang));
        }

        let sheet = Sheet::load(&options.skin)?;

        let state = State {
            skin: options.skin.clone(),
            click_through: options.click_through,
            roam: options.roam,
            sound: options.sound,
            lang,
        };
        let seed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0x9E37_79B9_7F4A_7C15);

        let mut pet = Box::new(Pet {
            hwnd,
            hdc_screen,
            hdc_mem,
            bitmap,
            old_bitmap,
            bits,
            pixel_count: (side as usize) * (side as usize) * 4,
            side,
            scale,
            base_speed: options.speed,
            interval_ms: options.interval_ms,
            sheet,
            // Speed follows the DPI, otherwise at 125%/150% the cat would look
            // slower than the web version (10 px per tick in CSS px).
            cat: Cat::new(start, start, options.speed * scale, seed),
            perch: None,
            mouse_window: None,
            drawn: None,
            glide: None,
            fast: None,
            ride: None,
            hidden: false,
            state,
            player: Player::default(),
            click_through: options.click_through,
            scale_pinned: options.scale.is_some(),
            menu_open: false,
            drag: None,
            tray_icon: null_mut(),
            tray_icon_owned: false,
            tray_visible: false,
            hook: null_mut(),
        });

        pet.cat.roam = options.roam;

        // `GetDpiForSystem` gives the primary monitor's DPI, not the monitor
        // where the window landed; `GetDpiForWindow` handles starting on a
        // secondary monitor. With an explicit `--scale` nothing is adjusted.
        if !pet.scale_pinned {
            let dpi = GetDpiForWindow(hwnd);
            if dpi != 0 {
                pet.on_dpi_changed(dpi);
            }
        }

        // First frame before showing: a layered window only becomes visible
        // after the first UpdateLayeredWindow.
        pet.render();
        pet.add_tray_icon();

        // Global mouse hook (WH_MOUSE_LL). If the system refuses it, the cat
        // keeps working through GetCursorPos.
        HOOK_HWND.store(hwnd as isize, Ordering::Relaxed);
        pet.update_hook();

        let pet_ptr = Box::into_raw(pet);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, pet_ptr as isize);

        ShowWindow(hwnd, SW_SHOWNOACTIVATE);

        let mods = match options.hotkeys {
            Hotkeys::WinAlt => MOD_WIN | MOD_ALT | MOD_NOREPEAT,
            Hotkeys::Shift => MOD_SHIFT | MOD_NOREPEAT,
            Hotkeys::Off => 0,
        };
        if mods != 0 {
            let prefix = options.hotkeys.label();
            for (id, key, action) in [
                (HOTKEY_SLEEP, b'Z' as u32, Msg::ActionSleep),
                (HOTKEY_NEXT_SKIN, b'X' as u32, Msg::ActionNextSkin),
                (HOTKEY_CLICK_THROUGH, b'C' as u32, Msg::ActionClickThrough),
                (HOTKEY_QUIT, b'Q' as u32, Msg::ActionQuit),
            ] {
                if RegisterHotKey(hwnd, id, mods, key) == 0 {
                    let combo = format!("{prefix}+{}", (key as u8) as char);
                    eprintln!(
                        "deskneko: {}",
                        Msg::HotkeyUnavailable {
                            combo,
                            action: action.text(lang),
                        }
                        .text(lang)
                    );
                }
            }
        }

        SetTimer(hwnd, TIMER_ID, options.interval_ms, None);
        SetTimer(hwnd, TOPMOST_TIMER_ID, TOPMOST_INTERVAL_MS, None);

        let mut msg: MSG = zeroed();
        loop {
            if GetMessageW(&mut msg, null_mut(), 0, 0) <= 0 {
                break;
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    Ok(())
}
