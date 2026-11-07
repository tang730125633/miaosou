//! Offscreen rendering of this process's own windows; no desktop capture or input injection.
use super::*;
use std::path::Path;
unsafe fn capture(h: HWND, path: &Path) -> Result<(), String> {
    let mut r: RECT = std::mem::zeroed();
    GetClientRect(h, &mut r);
    let (w, height) = (r.right, r.bottom);
    let screen = GetDC(h);
    let dc = CreateCompatibleDC(screen);
    let bitmap = CreateCompatibleBitmap(screen, w, height);
    let old = SelectObject(dc, bitmap as _);
    FillRect(dc, &r, app_bg());
    SendMessageW(h, WM_ERASEBKGND, dc as usize, 0);
    SendMessageW(h, WM_PRINTCLIENT, dc as usize, PRF_CLIENT as isize);
    let mut child = GetWindow(h, GW_CHILD);
    while !child.is_null() {
        if GetWindowLongPtrW(child, GWL_STYLE) & WS_VISIBLE as isize == 0 {
            child = GetWindow(child, GW_HWNDNEXT);
            continue;
        }
        let mut rect: RECT = std::mem::zeroed();
        GetWindowRect(child, &mut rect);
        let mut origin = POINT {
            x: rect.left,
            y: rect.top,
        };
        ScreenToClient(h, &mut origin);
        let saved = SaveDC(dc);
        SetViewportOrgEx(dc, origin.x, origin.y, null_mut());
        IntersectClipRect(dc, 0, 0, rect.right - rect.left, rect.bottom - rect.top);
        SendMessageW(
            child,
            WM_PRINT,
            dc as usize,
            (PRF_CLIENT | PRF_ERASEBKGND | PRF_CHILDREN) as isize,
        );
        RestoreDC(dc, saved);
        child = GetWindow(child, GW_HWNDNEXT);
    }
    // Hidden native edit/combo controls omit text in WM_PRINT; draw their actual stored text at their actual bounds.
    for id in [1, 3, 4, 7, 403, 420, 421] {
        let child = GetDlgItem(h, id);
        if child.is_null() {
            continue;
        }
        let mut rect: RECT = std::mem::zeroed();
        GetWindowRect(child, &mut rect);
        let mut a = POINT {
            x: rect.left,
            y: rect.top,
        };
        let mut b = POINT {
            x: rect.right,
            y: rect.bottom,
        };
        ScreenToClient(h, &mut a);
        ScreenToClient(h, &mut b);
        let mut r = RECT {
            left: a.x,
            top: a.y,
            right: b.x,
            bottom: b.y,
        };
        let value = if [3, 4, 7, 420, 421].contains(&id) {
            let i = SendMessageW(child, CB_GETCURSEL, 0, 0);
            let mut b = vec![0u16; 128];
            SendMessageW(child, CB_GETLBTEXT, i as usize, b.as_mut_ptr() as isize);
            String::from_utf16_lossy(&b[..b.iter().position(|x| *x == 0).unwrap_or(b.len())])
        } else {
            text(child)
        };
        if [1, 403].contains(&id) {
            FillRect(dc, &r, GetStockObject(WHITE_BRUSH) as _);
        } else {
            r.right -= 25;
            FillRect(dc, &r, GetStockObject(WHITE_BRUSH) as _);
        }
        SetBkMode(dc, TRANSPARENT as i32);
        SetTextColor(dc, theme::INK);
        SelectObject(dc, SendMessageW(child, WM_GETFONT, 0, 0) as HGDIOBJ);
        r.left += 4;
        DrawTextW(
            dc,
            wide(&value).as_ptr(),
            -1,
            &mut r,
            DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
    }

    SelectObject(dc, old);
    let mut info: BITMAPINFO = std::mem::zeroed();
    info.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
    info.bmiHeader.biWidth = w;
    info.bmiHeader.biHeight = -height;
    info.bmiHeader.biPlanes = 1;
    info.bmiHeader.biBitCount = 32;
    let mut data = vec![0u8; (w * height * 4) as usize];
    let copied = GetDIBits(
        dc,
        bitmap,
        0,
        height as u32,
        data.as_mut_ptr() as _,
        &mut info,
        DIB_RGB_COLORS,
    );
    DeleteObject(bitmap as _);
    DeleteDC(dc);
    ReleaseDC(h, screen);
    if copied == 0 {
        return Err("offscreen render failed".into());
    }
    for p in data.as_chunks_mut::<4>().0 {
        p.swap(0, 2);
        p[3] = 255;
    }
    image::save_buffer(
        path,
        &data,
        w as u32,
        height as u32,
        image::ColorType::Rgba8,
    )
    .map_err(|e| e.to_string())
}
unsafe fn app_bg() -> HBRUSH {
    GetStockObject(WHITE_BRUSH) as _
}
pub unsafe fn render(h: HWND) -> Result<(), String> {
    let out = std::env::current_dir()
        .map_err(|e| e.to_string())?
        .join("design-preview")
        .join(format!("dpi-{}", dpi::get(h)));
    std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    let a = app(h);
    label(a.edit, "《方案》。md");
    SendMessageW(h, COMPOSITION_MESSAGE, 1, 0);
    SendMessageW(h, WM_TIMER, 2, 0);
    assert_eq!(
        text(a.edit),
        "《方案》。md",
        "do not rewrite active IME composition"
    );
    SendMessageW(h, COMPOSITION_MESSAGE, 0, 0);
    SendMessageW(a.edit, EM_SETSEL, 8, 8);
    SendMessageW(h, WM_TIMER, 2, 0);
    assert_eq!(text(a.edit), "方案.md", "committed input must normalize");
    let mut caret = 0u32;
    SendMessageW(a.edit, EM_GETSEL, &mut caret as *mut u32 as usize, 0);
    assert_eq!(caret, 5);
    label(a.edit, "方案");
    a.rows = [
        (
            "排版 Skill 方案.md",
            r"D:\示例项目\交付\排版Skill方案-20261028\方案.md",
        ),
        ("产品展示方案.pdf", r"D:\项目资料\演示\产品展示方案.pdf"),
        ("方案讨论记录.txt", r"D:\项目资料\会议\方案讨论记录.txt"),
    ]
    .into_iter()
    .map(|(name, path)| {
        let (roman, initials) = romanize(name);
        Entry {
            name: name.into(),
            path: path.into(),
            lower: path.to_lowercase(),
            modified: 0,
            dir: false,
            roman,
            initials,
        }
    })
    .collect();
    for e in &a.rows {
        let key = Path::new(&e.path)
            .extension()
            .unwrap()
            .to_string_lossy()
            .to_string();
        let mut info: SHFILEINFOW = std::mem::zeroed();
        SHGetFileInfoW(
            wide(&e.path).as_ptr(),
            128,
            &mut info,
            std::mem::size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICON | SHGFI_LARGEICON | SHGFI_USEFILEATTRIBUTES,
        );
        a.icons.insert(key, info.hIcon);
        SendMessageW(a.list, LB_ADDSTRING, 0, wide(&e.name).as_ptr() as isize);
    }
    SendMessageW(a.list, LB_SETCURSEL, 0, 0);
    label(a.detail, &a.rows[0].path);
    label(
        a.status,
        "离线界面预览 · 示例结果 3 项 · Enter 打开 / 空格预览",
    );
    let requested = dpi::get(h);
    let search_before = text(a.edit);
    SendMessageW(a.edit, EM_SETSEL, 1, 1);
    for next in [96u32, 144, 120, 192, requested] {
        dpi::set_preview(next);
        dpi::initial(h, 1060, 820);
        let mut rect: RECT = std::mem::zeroed();
        GetWindowRect(h, &mut rect);
        SendMessageW(
            h,
            WM_DPICHANGED,
            (next | (next << 16)) as usize,
            &rect as *const RECT as isize,
        );
        let mut font: LOGFONTW = std::mem::zeroed();
        assert_ne!(
            GetObjectW(
                app(h).font as _,
                std::mem::size_of::<LOGFONTW>() as i32,
                &mut font as *mut LOGFONTW as _
            ),
            0
        );
        assert_eq!(font.lfHeight, -dpi::scale(20, next));
        assert_eq!(
            SendMessageW(app(h).list, LB_GETITEMHEIGHT, 0, 0),
            dpi::scale(68, next) as isize
        );
        assert_eq!(text(app(h).edit), search_before);
        let mut caret = 0u32;
        SendMessageW(app(h).edit, EM_GETSEL, &mut caret as *mut u32 as usize, 0);
        assert_eq!(caret, 1, "DPI change must preserve caret");
    }
    capture(h, &out.join("main.png"))?;
    SendMessageW(a.kind, CB_SETCURSEL, 2, 0);
    SendMessageW(a.list, LB_RESETCONTENT, 0, 0);
    a.rows.clear();
    for id in [10, 11, 12, 13, 16] {
        EnableWindow(GetDlgItem(h, id), 0);
    }
    label(
        a.detail,
        "当前类型筛选隐藏了 3 项匹配，点击“清除筛选”查看。",
    );
    ShowWindow(GetDlgItem(h, 19), SW_SHOW);
    capture(h, &out.join("filtered-empty.png"))?;
    let settings = settings_window::create(h, false);
    if settings.is_null() {
        return Err("settings window not created".into());
    }
    let before = text(a.edit);
    label(GetDlgItem(settings, 403), r"D:\新的搜索目录");
    assert_eq!(
        text(a.edit),
        before,
        "settings must never overwrite search text"
    );
    assert_ne!(GetDlgItem(settings, 403), a.edit);
    assert_eq!(text(GetDlgItem(h, 14)), "设置范围");
    capture(settings, &out.join("settings.png"))?;
    DestroyWindow(settings);
    std::fs::write(out.join("verification.txt"),"PASS: simulated DPI changes preserve font size, row height and search text; punctuation normalization and IME-composition guard on hidden controls; two independent windows and edit controls; settings input leaves main search text unchanged; offscreen layout rendering with native control text reconstruction, no visible window, no tray or hotkey registration. Samples are illustrative, not live search results.").map_err(|e|e.to_string())?;
    Ok(())
}
