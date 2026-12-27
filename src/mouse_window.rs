//! The little mouse that runs across the desktop: a second layered window,
//! always click-through, that only lives during a chase.

use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::Graphics::Gdi::{
    CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, ReleaseDC, SelectObject, HBITMAP, HDC,
    HGDIOBJ,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, ShowWindow, SW_SHOWNOACTIVATE, WS_EX_LAYERED, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

use crate::app::{Point, Prey};
use crate::pet_window::{corner, make_dib, move_to, pixel_side, present, wide, WINDOW_CLASS};
use crate::sprites::{Cell, Sheet, MOUSE_FRAMES};

/// The mouse's paws are higher in the cell than the cat's: lines them up.
const DROP: f64 = 3.0;

pub struct MouseWindow {
    hwnd: HWND,
    hdc_screen: HDC,
    hdc_mem: HDC,
    bitmap: HBITMAP,
    old_bitmap: HGDIOBJ,
    bits: *mut u8,
    side: i32,
    scale: f64,
    sheet: Sheet,
    /// Cell now on screen.
    drawn: Option<Cell>,
}

impl MouseWindow {
    /// `None` if Windows refuses any resource: the cat then runs after nothing.
    pub fn new(scale: f64) -> Option<MouseWindow> {
        let sheet = Sheet::load_mouse().ok()?;
        let side = pixel_side(scale);
        unsafe {
            let hwnd = CreateWindowExW(
                WS_EX_LAYERED
                    | WS_EX_TOPMOST
                    | WS_EX_TOOLWINDOW
                    | WS_EX_NOACTIVATE
                    | WS_EX_TRANSPARENT,
                wide(WINDOW_CLASS).as_ptr(),
                null(),
                WS_POPUP,
                0,
                0,
                side,
                side,
                null_mut(),
                null_mut(),
                GetModuleHandleW(null()),
                null(),
            );
            if hwnd.is_null() {
                return None;
            }
            let hdc_screen = GetDC(null_mut());
            let hdc_mem = CreateCompatibleDC(hdc_screen);
            let Some((bitmap, bits)) = make_dib(hdc_screen, side) else {
                DeleteDC(hdc_mem);
                ReleaseDC(null_mut(), hdc_screen);
                DestroyWindow(hwnd);
                return None;
            };
            let old_bitmap = SelectObject(hdc_mem, bitmap);
            Some(MouseWindow {
                hwnd,
                hdc_screen,
                hdc_mem,
                bitmap,
                old_bitmap,
                bits,
                side,
                scale,
                sheet,
                drawn: None,
            })
        }
    }

    pub fn show(&mut self, prey: &Prey) {
        let cell = ((prey.frame % MOUSE_FRAMES) as u8, (prey.dir > 0.0) as u8);
        let center = Point::new(prey.pos.x, prey.pos.y + DROP * self.scale);
        let at = corner(center, self.side);
        if self.drawn == Some(cell) {
            unsafe { move_to(self.hwnd, at) };
            return;
        }
        let len = (self.side * self.side * 4) as usize;
        unsafe {
            let out = std::slice::from_raw_parts_mut(self.bits, len);
            self.sheet.blit(cell, self.scale, out);
            present(self.hwnd, self.hdc_screen, self.hdc_mem, self.side, at);
            if self.drawn.is_none() {
                ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
            }
        }
        self.drawn = Some(cell);
    }
}

impl Drop for MouseWindow {
    fn drop(&mut self) {
        unsafe {
            DestroyWindow(self.hwnd);
            SelectObject(self.hdc_mem, self.old_bitmap);
            DeleteObject(self.bitmap);
            DeleteDC(self.hdc_mem);
            ReleaseDC(null_mut(), self.hdc_screen);
        }
    }
}
