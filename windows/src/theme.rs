use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    UI::{Controls::*, WindowsAndMessaging::*},
};
pub const BG: u32 = rgb(244, 246, 245);
pub const INK: u32 = rgb(28, 43, 42);
pub const MUTED: u32 = rgb(80, 99, 96);
pub const ACCENT: u32 = rgb(27, 91, 77);
pub const SELECTED: u32 = rgb(224, 240, 232);
pub const BORDER: u32 = rgb(190, 205, 199);
pub const MATCH: u32 = rgb(142, 57, 24);
pub const fn rgb(r: u8, g: u8, b: u8) -> u32 {
    r as u32 | ((g as u32) << 8) | ((b as u32) << 16)
}
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}
pub unsafe fn round(dc: HDC, r: RECT, fill: u32, line: u32, radius: i32) {
    let brush = CreateSolidBrush(fill);
    let pen = CreatePen(PS_SOLID, 1, line);
    let oldb = SelectObject(dc, brush as _);
    let oldp = SelectObject(dc, pen as _);
    RoundRect(dc, r.left, r.top, r.right, r.bottom, radius, radius);
    SelectObject(dc, oldb);
    SelectObject(dc, oldp);
    DeleteObject(brush as _);
    DeleteObject(pen as _);
}
pub unsafe fn button(item: &DRAWITEMSTRUCT, primary: bool, font: HFONT) {
    let primary = primary && item.itemState & ODS_DISABLED == 0;
    let mut bg = if primary { ACCENT } else { 0xFFFFFF };
    if item.itemState & ODS_SELECTED != 0 {
        bg = if primary { rgb(19, 65, 55) } else { SELECTED };
    }
    let dc = item.hDC;
    round(
        dc,
        item.rcItem,
        bg,
        if primary { ACCENT } else { BORDER },
        crate::dpi::px(item.hwndItem, 12),
    );
    SetBkMode(dc, TRANSPARENT as i32);
    SetTextColor(
        dc,
        if item.itemState & ODS_DISABLED != 0 {
            MUTED
        } else if primary {
            0xFFFFFF
        } else {
            INK
        },
    );
    let old = SelectObject(dc, font as _);
    let n = GetWindowTextLengthW(item.hwndItem);
    let mut text = vec![0u16; n as usize + 1];
    GetWindowTextW(item.hwndItem, text.as_mut_ptr(), text.len() as i32);
    let mut r = item.rcItem;
    DrawTextW(
        dc,
        text.as_ptr(),
        -1,
        &mut r,
        DT_SINGLELINE | DT_CENTER | DT_VCENTER | DT_NOPREFIX,
    );
    if item.itemState & ODS_FOCUS != 0 {
        InflateRect(
            &mut r,
            -crate::dpi::px(item.hwndItem, 4),
            -crate::dpi::px(item.hwndItem, 4),
        );
        DrawFocusRect(dc, &r);
    }
    SelectObject(dc, old);
}
pub unsafe fn font(size: i32, weight: i32) -> HFONT {
    CreateFontW(
        -size,
        0,
        0,
        0,
        weight,
        0,
        0,
        0,
        DEFAULT_CHARSET as u32,
        0,
        0,
        CLEARTYPE_QUALITY as u32,
        0,
        wide("Microsoft YaHei UI").as_ptr(),
    )
}
pub unsafe fn font_for(h: HWND, size: i32, weight: i32) -> HFONT {
    font(crate::dpi::px(h, size), weight)
}
pub unsafe fn font_at(size: i32, weight: i32, dpi: u32) -> HFONT {
    font(crate::dpi::scale(size, dpi), weight)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn luminance(c: u32) -> f64 {
        let channel = |v: u32| {
            let x = (v & 255) as f64 / 255.0;
            if x <= 0.04045 {
                x / 12.92
            } else {
                ((x + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * channel(c) + 0.7152 * channel(c >> 8) + 0.0722 * channel(c >> 16)
    }
    #[test]
    fn readable_color_pairs() {
        for (a, b) in [
            (INK, BG),
            (MUTED, BG),
            (MATCH, SELECTED),
            (0xFFFFFF, ACCENT),
        ] {
            let (x, y) = (luminance(a), luminance(b));
            let ratio = (x.max(y) + 0.05) / (x.min(y) + 0.05);
            assert!(ratio >= 4.5, "contrast {ratio}");
        }
    }
}
