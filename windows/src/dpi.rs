use std::{
    ptr::null_mut,
    sync::atomic::{AtomicU32, Ordering},
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    UI::{HiDpi::*, WindowsAndMessaging::*},
};
static PREVIEW_DPI: AtomicU32 = AtomicU32::new(0);
pub fn set_preview(value: u32) {
    assert!([0, 96, 120, 144, 192].contains(&value));
    PREVIEW_DPI.store(value, Ordering::Relaxed);
}
pub fn preview() -> u32 {
    PREVIEW_DPI.load(Ordering::Relaxed)
}
pub fn scale(value: i32, dpi: u32) -> i32 {
    ((value as i64 * dpi as i64 + 48) / 96) as i32
}
pub unsafe fn get(h: HWND) -> u32 {
    let forced = preview();
    if forced != 0 {
        forced
    } else {
        GetDpiForWindow(h).max(96)
    }
}
pub unsafe fn px(h: HWND, value: i32) -> i32 {
    scale(value, get(h))
}
pub unsafe fn client(h: HWND) -> (i32, i32) {
    let mut r: RECT = std::mem::zeroed();
    GetClientRect(h, &mut r);
    let d = get(h) as i64;
    (
        (r.right as i64 * 96 / d) as i32,
        (r.bottom as i64 * 96 / d) as i32,
    )
}
pub unsafe fn move_window(h: HWND, x: i32, y: i32, w: i32, height: i32, repaint: BOOL) {
    let d = get(GetParent(h));
    MoveWindow(
        h,
        scale(x, d),
        scale(y, d),
        scale(w, d).max(1),
        scale(height, d).max(1),
        repaint,
    );
}
pub unsafe fn accept_rect(h: HWND, l: LPARAM) {
    if l != 0 {
        let r = &*(l as *const RECT);
        SetWindowPos(
            h,
            null_mut(),
            r.left,
            r.top,
            r.right - r.left,
            r.bottom - r.top,
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
}
pub fn fit_dimensions(desired: (i32, i32), work: (i32, i32)) -> (i32, i32) {
    (
        desired.0.min((work.0 - 24).max(1)),
        desired.1.min((work.1 - 24).max(1)),
    )
}
pub unsafe fn initial(h: HWND, w: i32, height: i32) {
    let d = get(h);
    let desired = (scale(w, d), scale(height, d));
    if preview() != 0 {
        SetWindowPos(
            h,
            null_mut(),
            0,
            0,
            desired.0,
            desired.1,
            SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
        return;
    }
    let monitor = MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST);
    let mut info: MONITORINFO = std::mem::zeroed();
    info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
    if GetMonitorInfoW(monitor, &mut info) != 0 {
        let r = info.rcWork;
        let (sizew, sizeh) = fit_dimensions(desired, (r.right - r.left, r.bottom - r.top));
        SetWindowPos(
            h,
            null_mut(),
            r.left + (r.right - r.left - sizew) / 2,
            r.top + (r.bottom - r.top - sizeh) / 2,
            sizew,
            sizeh,
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scales_and_work_area_limits() {
        for d in [96, 120, 144, 192] {
            assert_eq!(scale(96, d), d as i32);
            let size = fit_dimensions((scale(1060, d), scale(820, d)), (1920, 1040));
            assert!(size.0 <= 1920 && size.1 <= 1040);
            assert!(scale(68, d) >= scale(20, d) + scale(18, d) + scale(20, d));
        }
        assert_eq!(fit_dimensions((2000, 1600), (1280, 720)), (1256, 696));
    }
}
