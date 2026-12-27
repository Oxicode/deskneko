//! What the cat perceives of the desktop: windows to sit on and whether
//! somebody is using the computer. Read only.

use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};

use windows_sys::w;
use windows_sys::Win32::Foundation::{HWND, POINT, RECT};
use windows_sys::Win32::Graphics::Dwm::{
    DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS,
};
use windows_sys::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows_sys::Win32::System::SystemInformation::GetTickCount;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, GetForegroundWindow, GetShellWindow, GetTopWindow, GetWindow, GetWindowLongPtrW,
    IsIconic, IsWindowVisible, GWL_EXSTYLE, GWL_STYLE, GW_HWNDNEXT, WS_CAPTION, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_EX_TRANSPARENT,
};

use crate::app::Bounds;

/// Distance kept from the window corners when choosing a spot.
const MARGIN: i32 = 40;
/// Closest to a corner that a falling cat can land.
const CORNER: f64 = 12.0;

/// Milliseconds since the last keyboard or mouse input.
pub fn idle_ms() -> u32 {
    unsafe {
        let mut info: LASTINPUTINFO = zeroed();
        info.cbSize = size_of::<LASTINPUTINFO>() as u32;
        if GetLastInputInfo(&mut info) == 0 {
            return 0;
        }
        GetTickCount().wrapping_sub(info.dwTime)
    }
}

/// A spot on the top edge of a window.
#[derive(Clone, Copy)]
pub struct Perch {
    hwnd: HWND,
    /// Fraction of the width, so the cat keeps its place when it is resized.
    along: f64,
}

impl Perch {
    fn at(hwnd: HWND, r: &RECT, offset: f64) -> Perch {
        let width = (r.right - r.left) as f64;
        Perch {
            hwnd,
            along: offset / width,
        }
    }

    fn random(hwnd: HWND, r: &RECT, random: u64) -> Option<Perch> {
        let room = r.right - r.left - 2 * MARGIN;
        (room > 0).then(|| {
            let offset = MARGIN + (random % room as u64) as i32;
            Perch::at(hwnd, r, offset as f64)
        })
    }

    /// Where the spot is now, or `None` once it is gone (window closed,
    /// minimized or covered).
    pub fn spot(&self) -> Option<POINT> {
        let r = unsafe { visible_frame(self.hwnd) }?;
        let spot = POINT {
            x: r.left + (self.along * (r.right - r.left) as f64).round() as i32,
            y: r.top,
        };
        (unsafe { front_window(spot) } == self.hwnd).then_some(spot)
    }

    /// Another spot on the same window.
    pub fn elsewhere(&self, random: u64) -> Option<Perch> {
        let r = unsafe { visible_frame(self.hwnd) }?;
        Perch::random(self.hwnd, &r, random)
    }

    /// Random spot, on a random window, that lies inside `area` (the cat's
    /// centers) when the cat stands `foot` px above it.
    pub fn find(area: Bounds, foot: f64, random: u64) -> Option<Perch> {
        let mut found = Vec::new();
        each_window(|hwnd, r| {
            if let Some(perch) = Perch::random(hwnd, r, random >> 8) {
                if perch.spot().is_some_and(|p| stands_inside(p, foot, area)) {
                    found.push(perch);
                }
            }
            true
        });
        (!found.is_empty()).then(|| found[random as usize % found.len()])
    }

    /// First window edge met by feet going down from `from` to `to` at `x`.
    /// `reach` is how far beside the window the cat still holds on.
    pub fn below(x: f64, from: f64, to: f64, reach: f64) -> Option<(Perch, POINT)> {
        let mut best: Option<(Perch, POINT)> = None;
        // Windows come front to back: the ones already seen may cover the next.
        let mut seen: Vec<RECT> = Vec::new();
        each_window(|hwnd, r| {
            let (left, right, top) = (r.left as f64, r.right as f64, r.top as f64);
            let wide = right - left > 2.0 * CORNER;
            if wide && top >= from && top <= to && x >= left - reach && x <= right + reach {
                let offset = (x - left).clamp(CORNER, right - left - CORNER);
                let spot = POINT {
                    x: (left + offset).round() as i32,
                    y: r.top,
                };
                if best.is_none_or(|(_, b)| spot.y < b.y) && !seen.iter().any(|s| under(spot, s)) {
                    best = Some((Perch::at(hwnd, r, offset), spot));
                }
            }
            seen.push(*r);
            true
        });
        best
    }
}

/// Is the window in use covering the whole monitor where `cat` is, taskbar
/// included (video, game)?
pub fn fullscreen_over(cat: HWND) -> bool {
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.is_null() || hwnd == GetShellWindow() {
            return false;
        }
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32;
        let Some(r) = visible_frame(hwnd) else {
            return false;
        };
        let mut info: MONITORINFO = zeroed();
        info.cbSize = size_of::<MONITORINFO>() as u32;
        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        // The desktop has no title bar either, but it holds the icons.
        let desktop = !FindWindowExW(hwnd, null_mut(), w!("SHELLDLL_DefView"), null()).is_null();
        style & WS_CAPTION != WS_CAPTION
            && !desktop
            && monitor == MonitorFromWindow(cat, MONITOR_DEFAULTTONEAREST)
            && GetMonitorInfoW(monitor, &mut info) != 0
            && r.left <= info.rcMonitor.left
            && r.top <= info.rcMonitor.top
            && r.right >= info.rcMonitor.right
            && r.bottom >= info.rcMonitor.bottom
    }
}

/// Visible, ordinary windows from front to back, until `visit` returns false.
/// Overlays (always on top, tool windows, click-through) do not count.
fn each_window(mut visit: impl FnMut(HWND, &RECT) -> bool) {
    unsafe {
        let mut hwnd = GetTopWindow(null_mut());
        for _ in 0..1024 {
            if hwnd.is_null() {
                return;
            }
            let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
            if ex & (WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_TRANSPARENT) == 0 {
                if let Some(r) = visible_frame(hwnd) {
                    if !visit(hwnd, &r) {
                        return;
                    }
                }
            }
            hwnd = GetWindow(hwnd, GW_HWNDNEXT);
        }
    }
}

/// Ordinary window seen just under `spot`. Unlike `WindowFromPoint`, it looks
/// through the cat itself.
unsafe fn front_window(spot: POINT) -> HWND {
    let mut front = null_mut();
    each_window(|hwnd, r| {
        let hit = under(spot, r);
        if hit {
            front = hwnd;
        }
        !hit
    });
    front
}

/// Does `r` hold the point just under `spot`?
fn under(spot: POINT, r: &RECT) -> bool {
    let (x, y) = (spot.x, spot.y + 4);
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

/// Can the cat stand on `spot` without leaving `area`?
pub fn stands_inside(spot: POINT, foot: f64, area: Bounds) -> bool {
    let (x, y) = (spot.x as f64, spot.y as f64 - foot);
    x >= area.min_x && x <= area.max_x && y >= area.min_y && y <= area.max_y
}

/// Window rectangle without the invisible resize borders; `None` when the
/// window is not on screen.
unsafe fn visible_frame(hwnd: HWND) -> Option<RECT> {
    if IsWindowVisible(hwnd) == 0 || IsIconic(hwnd) != 0 {
        return None;
    }
    let mut cloaked = 0u32;
    DwmGetWindowAttribute(
        hwnd,
        DWMWA_CLOAKED as u32,
        (&mut cloaked as *mut u32).cast(),
        size_of::<u32>() as u32,
    );
    let mut r: RECT = zeroed();
    let ok = DwmGetWindowAttribute(
        hwnd,
        DWMWA_EXTENDED_FRAME_BOUNDS as u32,
        (&mut r as *mut RECT).cast(),
        size_of::<RECT>() as u32,
    ) == 0;
    (ok && cloaked == 0).then_some(r)
}
