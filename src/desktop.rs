//! What the cat perceives of the desktop: windows to sit on and whether
//! somebody is using the computer. Read only.

use std::mem::{size_of, zeroed};
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::{HWND, POINT, RECT};
use windows_sys::Win32::Graphics::Dwm::{
    DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS,
};
use windows_sys::Win32::System::SystemInformation::GetTickCount;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetAncestor, GetTopWindow, GetWindow, GetWindowLongPtrW, IsIconic, IsWindowVisible,
    WindowFromPoint, GA_ROOT, GWL_EXSTYLE, GW_HWNDNEXT, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
};

use crate::app::Bounds;

/// Distance kept from the window corners.
const MARGIN: i32 = 40;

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

/// A spot on the top edge of a window, `offset` px from its left side.
#[derive(Clone, Copy)]
pub struct Perch {
    hwnd: HWND,
    offset: i32,
}

impl Perch {
    /// Where the spot is now, or `None` once it is gone (window closed,
    /// minimized, covered, shrunk...).
    pub fn spot(&self) -> Option<POINT> {
        let r = unsafe { visible_frame(self.hwnd) }?;
        if self.offset > r.right - r.left - MARGIN {
            return None;
        }
        let spot = POINT {
            x: r.left + self.offset,
            y: r.top,
        };
        let below = POINT {
            x: spot.x,
            y: spot.y + 4,
        };
        let front = unsafe { GetAncestor(WindowFromPoint(below), GA_ROOT) };
        (front == self.hwnd).then_some(spot)
    }

    /// Another spot on the same window.
    pub fn along(&self, random: u64) -> Option<Perch> {
        let r = unsafe { visible_frame(self.hwnd) }?;
        Perch::on(self.hwnd, &r, random)
    }

    fn on(hwnd: HWND, r: &RECT, random: u64) -> Option<Perch> {
        let room = r.right - r.left - 2 * MARGIN;
        (room > 0).then(|| Perch {
            hwnd,
            offset: MARGIN + (random % room as u64) as i32,
        })
    }

    /// Random spot, on a random window, that lies inside `area` (the cat's
    /// centers) when the cat stands `foot` px above it.
    pub fn find(area: Bounds, foot: f64, random: u64) -> Option<Perch> {
        let mut found = Vec::new();
        unsafe {
            let mut hwnd = GetTopWindow(null_mut());
            for _ in 0..1024 {
                if hwnd.is_null() {
                    break;
                }
                let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
                if ex & (WS_EX_TOPMOST | WS_EX_TOOLWINDOW) == 0 {
                    let perch = visible_frame(hwnd).and_then(|r| Perch::on(hwnd, &r, random >> 8));
                    if let Some(perch) = perch {
                        if perch.spot().is_some_and(|p| stands_inside(p, foot, area)) {
                            found.push(perch);
                        }
                    }
                }
                hwnd = GetWindow(hwnd, GW_HWNDNEXT);
            }
        }
        (!found.is_empty()).then(|| found[random as usize % found.len()])
    }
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
