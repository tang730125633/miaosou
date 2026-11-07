use crate::{dpi, theme};
use std::{path::Path, ptr::null_mut};
use windows_sys::Win32::{
    Foundation::*, Graphics::Gdi::*, System::LibraryLoader::*, UI::WindowsAndMessaging::*,
};
use zel_find::preview::{self, Preview};
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}
struct View {
    content: Preview,
    edit: HWND,
    font: HFONT,
}
unsafe extern "system" fn proc(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let ptr = GetWindowLongPtrW(h, GWLP_USERDATA) as *mut View;
    if ptr.is_null() {
        return DefWindowProcW(h, msg, w, l);
    }
    match msg {
        WM_DPICHANGED => {
            let v = &mut *ptr;
            let old = v.font;
            v.font = theme::font_at(20, 400, (w & 0xffff) as u32);
            if !v.edit.is_null() {
                SendMessageW(v.edit, WM_SETFONT, v.font as usize, 1);
            }
            DeleteObject(old as _);
            dpi::accept_rect(h, l);
            SendMessageW(h, WM_SIZE, 0, 0);
            0
        }
        WM_SIZE => {
            let v = &*ptr;
            if !v.edit.is_null() {
                let mut r: RECT = std::mem::zeroed();
                GetClientRect(h, &mut r);
                let (w, height) = dpi::client(h);
                dpi::move_window(v.edit, 12, 12, w - 24, height - 24, 1);
            }
            InvalidateRect(h, null_mut(), 1);
            0
        }
        WM_PAINT => {
            let v = &*ptr;
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let dc = BeginPaint(h, &mut ps);
            if let Preview::Image {
                width,
                height,
                bgra,
            } = &v.content
            {
                let mut r: RECT = std::mem::zeroed();
                GetClientRect(h, &mut r);
                let scale = ((r.right - 24).max(1) as f64 / *width as f64)
                    .min((r.bottom - 24).max(1) as f64 / *height as f64);
                let scale = scale.min(1.0);
                let (w, h) = (
                    (*width as f64 * scale) as i32,
                    (*height as f64 * scale) as i32,
                );
                let mut info: BITMAPINFO = std::mem::zeroed();
                info.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
                info.bmiHeader.biWidth = *width as i32;
                info.bmiHeader.biHeight = -(*height as i32);
                info.bmiHeader.biPlanes = 1;
                info.bmiHeader.biBitCount = 32;
                SetStretchBltMode(dc, HALFTONE);
                StretchDIBits(
                    dc,
                    (r.right - w) / 2,
                    (r.bottom - h) / 2,
                    w,
                    h,
                    0,
                    0,
                    *width as i32,
                    *height as i32,
                    bgra.as_ptr() as _,
                    &info,
                    DIB_RGB_COLORS,
                    SRCCOPY,
                );
            }
            EndPaint(h, &ps);
            0
        }
        WM_CLOSE => {
            DestroyWindow(h);
            0
        }
        WM_NCDESTROY => {
            let v = Box::from_raw(ptr);
            DeleteObject(v.font as _);
            SetWindowLongPtrW(h, GWLP_USERDATA, 0);
            DefWindowProcW(h, msg, w, l)
        }
        _ => DefWindowProcW(h, msg, w, l),
    }
}
pub unsafe fn show(owner: HWND, path: &str) -> Result<HWND, String> {
    let content = preview::load(Path::new(path))?;
    show_content(owner, &format!("预览 · {path}"), content)
}
pub unsafe fn show_text(owner: HWND, title: &str, text: String) -> Result<HWND, String> {
    show_content(owner, title, Preview::Text(text))
}
unsafe fn show_content(owner: HWND, title: &str, content: Preview) -> Result<HWND, String> {
    let class = wide("ZelFindPreview");
    let instance = GetModuleHandleW(null_mut());
    let wc = WNDCLASSW {
        lpfnWndProc: Some(proc),
        hInstance: instance,
        hIcon: zel_find::platform::app_icon(32),
        lpszClassName: class.as_ptr(),
        hCursor: LoadCursorW(null_mut(), IDC_ARROW),
        hbrBackground: (COLOR_WINDOW + 1) as _,
        ..std::mem::zeroed()
    };
    RegisterClassW(&wc);
    let h = CreateWindowExW(
        0,
        class.as_ptr(),
        wide(title).as_ptr(),
        WS_OVERLAPPEDWINDOW,
        CW_USEDEFAULT,
        CW_USEDEFAULT,
        850,
        650,
        owner,
        null_mut(),
        instance,
        null_mut(),
    );
    if h.is_null() {
        return Err("无法创建预览窗口".into());
    }
    let font = theme::font_for(h, 20, 400);
    let edit = if let Preview::Text(ref text) = content {
        let e = CreateWindowExW(
            0,
            wide("EDIT").as_ptr(),
            wide(text).as_ptr(),
            WS_CHILD
                | WS_VISIBLE
                | WS_VSCROLL
                | ES_MULTILINE as u32
                | ES_READONLY as u32
                | ES_AUTOVSCROLL as u32,
            12,
            12,
            800,
            580,
            h,
            null_mut(),
            instance,
            null_mut(),
        );
        SendMessageW(e, WM_SETFONT, font as usize, 1);
        e
    } else {
        null_mut()
    };
    SetWindowLongPtrW(
        h,
        GWLP_USERDATA,
        Box::into_raw(Box::new(View {
            content,
            edit,
            font,
        })) as isize,
    );
    dpi::initial(h, 850, 650);
    SendMessageW(h, WM_SIZE, 0, 0);
    ShowWindow(h, SW_SHOW);
    Ok(h)
}
