#![windows_subsystem = "windows"]
mod design_preview;
mod dpi;
mod preview_window;
mod settings_window;
mod theme;
use std::collections::HashMap;
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Arc,
};
use std::{
    path::PathBuf,
    ptr::null_mut,
    sync::mpsc::{self, Receiver, Sender},
};
use windows_sys::Win32::UI::Controls::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    System::{DataExchange::*, LibraryLoader::*, Memory::*, Threading::*},
    UI::{Shell::*, WindowsAndMessaging::*},
};
use zel_find::core::*;
use zel_find::engine::{engine_managed, Control, Event, IndexStatus, Work};
use zel_find::{
    diagnostics::SearchHint,
    hotkey::{self, Hotkey, HotkeyState, Registration},
    hotkey_windows::WindowsRegistration,
    settings,
};
use zel_find::{platform, presentation};
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}
struct App {
    edit: HWND,
    list: HWND,
    status: HWND,
    detail: HWND,
    kind: HWND,
    period: HWND,
    sort: HWND,
    latest: Arc<AtomicU64>,
    icons: HashMap<String, HICON>,
    tray_ok: bool,
    preview: HWND,
    drag_start: Option<POINT>,
    tx: Sender<Work>,
    rx: Receiver<Event>,
    rows: Vec<Entry>,
    indexed: usize,
    scan_status: String,
    font: HFONT,
    title_font: HFONT,
    path_font: HFONT,
    bg: HBRUSH,
    settings: HWND,
    shortcut: HotkeyState,
    hotkey_warning: String,
    engine_stop: Arc<AtomicBool>,
    engine_join: Option<std::thread::JoinHandle<()>>,
    index_info: IndexStatus,
    hint: SearchHint,
    query_stats: String,
    composing: bool,
}
unsafe fn text(hwnd: HWND) -> String {
    let n = GetWindowTextLengthW(hwnd);
    let mut b = vec![0u16; n as usize + 1];
    GetWindowTextW(hwnd, b.as_mut_ptr(), b.len() as i32);
    String::from_utf16_lossy(&b[..n as usize])
}
unsafe fn label(h: HWND, s: &str) {
    SetWindowTextW(h, wide(s).as_ptr());
}
unsafe fn control(parent: HWND, class: &str, title: &str, style: u32, id: usize) -> HWND {
    CreateWindowExW(
        0,
        wide(class).as_ptr(),
        wide(title).as_ptr(),
        WS_CHILD | WS_VISIBLE | style,
        0,
        0,
        10,
        10,
        parent,
        id as _,
        GetModuleHandleW(null_mut()),
        null_mut(),
    )
}
unsafe fn app(hwnd: HWND) -> &'static mut App {
    &mut *(GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App)
}
unsafe fn search(a: &App) {
    let k = SendMessageW(a.kind, CB_GETCURSEL, 0, 0) as usize;
    let p = SendMessageW(a.period, CB_GETCURSEL, 0, 0) as usize;
    let d = [0, 1, 7, 30].get(p).copied().unwrap_or(0);
    let id = a.latest.fetch_add(1, Ordering::Relaxed) + 1;
    let sort = SendMessageW(a.sort, CB_GETCURSEL, 0, 0) as usize;
    let _ = a.tx.send(Work::QueryV2(text(a.edit), k, d, sort, id));
}
unsafe fn selected(a: &App) -> Option<&Entry> {
    let i = SendMessageW(a.list, LB_GETCURSEL, 0, 0);
    if i < 0 {
        None
    } else {
        a.rows.get(i as usize)
    }
}
unsafe fn copy(s: &str) {
    if OpenClipboard(null_mut()) == 0 {
        return;
    }
    let w = wide(s);
    let h = GlobalAlloc(GMEM_MOVEABLE, w.len() * 2);
    if !h.is_null() {
        let p = GlobalLock(h);
        if !p.is_null() {
            std::ptr::copy_nonoverlapping(w.as_ptr(), p as *mut u16, w.len());
            GlobalUnlock(h);
            EmptyClipboard();
            if SetClipboardData(13, h).is_null() {
                GlobalFree(h);
            }
        } else {
            GlobalFree(h);
        }
    }
    CloseClipboard();
}
unsafe fn action(a: &App, locate: bool) {
    if let Some(e) = selected(a) {
        if !PathBuf::from(&e.path).exists() {
            label(a.detail, "文件已移动或删除，请刷新后重试");
            return;
        }
        let result = if locate {
            ShellExecuteW(
                null_mut(),
                wide("open").as_ptr(),
                wide("explorer.exe").as_ptr(),
                wide(&format!("/select,\"{}\"", e.path)).as_ptr(),
                null_mut(),
                SW_SHOWNORMAL,
            )
        } else {
            ShellExecuteW(
                null_mut(),
                wide("open").as_ptr(),
                wide(&e.path).as_ptr(),
                null_mut(),
                null_mut(),
                SW_SHOWNORMAL,
            )
        };
        if result as usize <= 32 {
            label(
                a.detail,
                &format!(
                    "系统未能打开该项目（错误 {}）。可以复制完整路径，使用支持此路径的程序打开。",
                    result as usize
                ),
            );
        }
    }
}
unsafe extern "system" fn proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if msg == WM_CREATE {
        return 0;
    }
    if GetWindowLongPtrW(hwnd, GWLP_USERDATA) == 0 {
        return DefWindowProcW(hwnd, msg, w, l);
    }
    let a = app(hwnd);
    if msg == RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()) {
        a.tray_ok = platform::tray_named(hwnd, NIM_ADD, &tray_title(a));
        return 0;
    }
    match msg {
        WM_DPICHANGED => {
            apply_dpi(hwnd, a, (w & 0xffff) as u32);
            dpi::accept_rect(hwnd, l);
            SendMessageW(hwnd, WM_SIZE, 0, 0);
            0
        }
        COMPOSITION_MESSAGE => {
            a.composing = w != 0;
            if !a.composing {
                SetTimer(hwnd, 2, 35, None);
            }
            0
        }
        platform::TRAY_MESSAGE => {
            if l as u32 == WM_LBUTTONUP || l as u32 == WM_LBUTTONDBLCLK {
                PostMessageW(hwnd, WM_HOTKEY, 0, 0);
            }
            if l as u32 == WM_RBUTTONUP {
                let menu = CreatePopupMenu();
                AppendMenuW(menu, MF_STRING, 100, wide("打开 Zel Find").as_ptr());
                AppendMenuW(menu, MF_STRING, 101, wide("退出 Zel Find").as_ptr());
                let mut p: POINT = std::mem::zeroed();
                GetCursorPos(&mut p);
                SetForegroundWindow(hwnd);
                let cmd = TrackPopupMenu(
                    menu,
                    TPM_RETURNCMD | TPM_RIGHTBUTTON,
                    p.x,
                    p.y,
                    0,
                    hwnd,
                    null_mut(),
                );
                DestroyMenu(menu);
                if cmd != 0 {
                    PostMessageW(hwnd, WM_COMMAND, cmd as usize, 0);
                }
                PostMessageW(hwnd, WM_NULL, 0, 0);
            }
            0
        }
        WM_GETMINMAXINFO => {
            let info = &mut *(l as *mut MINMAXINFO);
            info.ptMinTrackSize.x = dpi::px(hwnd, 780);
            info.ptMinTrackSize.y = dpi::px(hwnd, 640);
            0
        }

        WM_DRAWITEM => {
            let item = &*(l as *const DRAWITEMSTRUCT);
            if item.CtlType == ODT_BUTTON {
                theme::button(item, item.CtlID == 10, a.font);
                return 1;
            }
            if item.CtlID == 2 && item.itemID != u32::MAX {
                let selected = item.itemState & ODS_SELECTED != 0;
                let bg = CreateSolidBrush(if selected { theme::SELECTED } else { 0xFFFFFF });
                FillRect(item.hDC, &item.rcItem, bg);
                DeleteObject(bg as _);
                SetBkMode(item.hDC, TRANSPARENT as i32);
                SelectObject(item.hDC, a.font as _);
                let i = item.itemID as usize;
                let (name, path) = a
                    .rows
                    .get(i)
                    .map(|e| (e.name.clone(), e.path.clone()))
                    .unwrap_or_default();
                let mut r = item.rcItem;
                r.left += dpi::px(hwnd, 12);
                r.top += dpi::px(hwnd, 7);
                r.bottom = r.top + dpi::px(hwnd, 25);
                {
                    if let Some(e) = a.rows.get(i) {
                        let key = if e.dir {
                            "<folder>".into()
                        } else {
                            std::path::Path::new(&e.path)
                                .extension()
                                .unwrap_or_default()
                                .to_string_lossy()
                                .to_lowercase()
                        };
                        if let Some(icon) = a.icons.get(&key) {
                            DrawIconEx(
                                item.hDC,
                                r.left,
                                item.rcItem.top + dpi::px(hwnd, 15),
                                *icon,
                                dpi::px(hwnd, 32),
                                dpi::px(hwnd, 32),
                                0,
                                null_mut(),
                                DI_NORMAL,
                            );
                            r.left += dpi::px(hwnd, 42);
                        }
                    }
                }
                let saved = SaveDC(item.hDC);
                IntersectClipRect(item.hDC, r.left, r.top, r.right, r.bottom);
                let mut x = r.left;
                let segments = presentation::segments(&name, &text(a.edit));
                for (part, hit) in segments {
                    let w = wide(&part);
                    SetTextColor(item.hDC, if hit { theme::MATCH } else { theme::INK });
                    TextOutW(item.hDC, x, r.top, w.as_ptr(), (w.len() - 1) as i32);
                    let mut size: SIZE = std::mem::zeroed();
                    GetTextExtentPoint32W(item.hDC, w.as_ptr(), (w.len() - 1) as i32, &mut size);
                    x += size.cx;
                }
                RestoreDC(item.hDC, saved);
                r.top += dpi::px(hwnd, 25);
                r.bottom = item.rcItem.bottom - dpi::px(hwnd, 4);
                SelectObject(item.hDC, a.path_font as _);
                SetTextColor(item.hDC, theme::MUTED);
                DrawTextW(
                    item.hDC,
                    wide(&path).as_ptr(),
                    -1,
                    &mut r,
                    DT_SINGLELINE | DT_PATH_ELLIPSIS | DT_NOPREFIX,
                );
            }
            1
        }
        settings_window::SAVED => {
            a.engine_stop.store(true, Ordering::Relaxed);
            let _ = a.tx.send(Work::Stop);
            if let Some(old) = a.engine_join.take() {
                std::thread::spawn(move || {
                    let _ = old.join();
                });
            }
            let (tx, rx) = mpsc::channel();
            let (ev, events) = mpsc::channel();
            let roots = roots();
            let t = tx.clone();
            let latest = a.latest.clone();
            let stop = Arc::new(AtomicBool::new(false));
            a.engine_stop = stop.clone();
            a.engine_join = Some(std::thread::spawn(move || {
                engine_managed(
                    roots,
                    t,
                    rx,
                    ev,
                    config_dir(),
                    Control {
                        latest,
                        stop,
                        ..Default::default()
                    },
                )
            }));
            a.tx = tx;
            a.rx = events;
            a.scan_status = "正在按新范围扫描".into();
            label(a.detail, "设置已应用；可以继续在这里搜索文件。");
            search(a);
            0
        }
        settings_window::HOTKEY_APPLY => {
            let next = Hotkey {
                modifiers: w as u32,
                key: l as u32,
            };
            let mut backend = WindowsRegistration(hwnd);
            match a
                .shortcut
                .change(next, &mut backend, |k| hotkey::save(&config_dir(), k))
            {
                Ok(()) => {
                    a.hotkey_warning.clear();
                    platform::tray_named(hwnd, NIM_MODIFY, &tray_title(a));
                    update_status(a);
                    1
                }
                Err(e) => {
                    a.hotkey_warning = if a.shortcut.active.is_some() {
                        format!("{e} 原快捷键仍可用。")
                    } else {
                        format!("{e} 请用托盘打开。")
                    };
                    label(a.detail, &a.hotkey_warning);
                    update_status(a);
                    0
                }
            }
        }
        WM_ERASEBKGND => {
            let mut r: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut r);
            FillRect(w as HDC, &r, a.bg);
            1
        }
        WM_PAINT | WM_PRINTCLIENT => {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let dc = if msg == WM_PAINT {
                BeginPaint(hwnd, &mut ps)
            } else {
                w as HDC
            };
            let mut r: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut r);
            theme::round(
                dc,
                RECT {
                    left: dpi::px(hwnd, 22),
                    top: dpi::px(hwnd, 112),
                    right: r.right - dpi::px(hwnd, 22),
                    bottom: dpi::px(hwnd, 164),
                },
                0xFFFFFF,
                theme::BORDER,
                dpi::px(hwnd, 14),
            );
            theme::round(
                dc,
                RECT {
                    left: dpi::px(hwnd, 22),
                    top: dpi::px(hwnd, 246),
                    right: r.right - dpi::px(hwnd, 22),
                    bottom: r.bottom - dpi::px(hwnd, 222),
                },
                0xFFFFFF,
                theme::BORDER,
                dpi::px(hwnd, 14),
            );
            if msg == WM_PAINT {
                EndPaint(hwnd, &ps);
            }
            0
        }
        WM_CTLCOLORSTATIC | WM_CTLCOLORBTN => {
            SetBkMode(w as HDC, TRANSPARENT as i32);
            SetBkColor(w as HDC, theme::BG);
            SetTextColor(
                w as HDC,
                if GetDlgCtrlID(l as HWND) == 20 {
                    theme::INK
                } else {
                    theme::MUTED
                },
            );
            a.bg as isize
        }
        WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX => {
            SetBkColor(w as HDC, 0xFFFFFF);
            SetTextColor(w as HDC, theme::INK);
            GetStockObject(WHITE_BRUSH) as isize
        }
        WM_SIZE => {
            let mut r: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut r);
            let (width, height) = dpi::client(hwnd);
            dpi::move_window(GetDlgItem(hwnd, 20), 28, 20, width - 240, 38, 1);
            dpi::move_window(GetDlgItem(hwnd, 21), 28, 62, width - 60, 25, 1);
            dpi::move_window(GetDlgItem(hwnd, 22), 28, 90, 200, 22, 1);
            dpi::move_window(GetDlgItem(hwnd, 14), width - 160, 24, 132, 40, 1);
            dpi::move_window(a.edit, 36, 120, width - 72, 36, 1);
            dpi::move_window(a.kind, 28, 180, 165, 300, 1);
            dpi::move_window(a.period, 207, 180, 165, 300, 1);
            dpi::move_window(a.sort, 386, 180, 165, 300, 1);
            dpi::move_window(GetDlgItem(hwnd, 23), 28, 220, 200, 22, 1);
            dpi::move_window(a.list, 28, 252, width - 56, (height - 480).max(80), 1);
            dpi::move_window(a.detail, 28, height - 212, width - 56, 44, 1);
            for (id, x, ww) in [
                (10, 28, 120),
                (16, 160, 120),
                (11, 292, 140),
                (12, 444, 120),
                (13, 576, 140),
            ] {
                dpi::move_window(GetDlgItem(hwnd, id), x, height - 98, ww, 42, 1);
            }
            dpi::move_window(GetDlgItem(hwnd, 15), width - 146, 180, 118, 34, 1);
            dpi::move_window(GetDlgItem(hwnd, 19), 28, height - 156, 130, 34, 1);
            dpi::move_window(GetDlgItem(hwnd, 24), 170, height - 156, 180, 34, 1);
            dpi::move_window(GetDlgItem(hwnd, 25), width - 160, height - 156, 132, 34, 1);
            dpi::move_window(a.status, 28, height - 42, width - 56, 30, 1);
            InvalidateRect(hwnd, null_mut(), 1);
            0
        }
        WM_COMMAND => {
            let id = w & 0xffff;
            let event = (w >> 16) & 0xffff;
            if id == 1 && event == EN_CHANGE as usize {
                a.hint = SearchHint::default();
                ShowWindow(GetDlgItem(hwnd, 19), SW_HIDE);
                ShowWindow(GetDlgItem(hwnd, 24), SW_HIDE);
                a.latest.fetch_add(1, Ordering::Relaxed);
                SetTimer(hwnd, 2, 35, None);
            }
            if (id == 3 || id == 4 || id == 7) && event == CBN_SELCHANGE as usize {
                search(a);
            }
            if id == 2 && event == LBN_SELCHANGE as usize {
                if let Some(e) = selected(a) {
                    label(a.detail, &e.path);
                }
            }
            if id == 2 && event == LBN_DBLCLK as usize {
                action(a, false);
            }
            match id {
                19 => {
                    SendMessageW(a.kind, CB_SETCURSEL, 0, 0);
                    SendMessageW(a.period, CB_SETCURSEL, 0, 0);
                    search(a);
                }
                24 => {
                    if let Some(folder) = a.hint.add_folder.clone() {
                        let mut r = roots();
                        if !r.iter().any(|p| {
                            p.to_string_lossy()
                                .eq_ignore_ascii_case(&folder.to_string_lossy())
                        }) {
                            r.push(folder);
                        }
                        match settings::save_paths(&config_dir().join("folders.txt"), &r) {
                            Ok(()) => {
                                a.hint.add_folder = None;
                                ShowWindow(GetDlgItem(hwnd, 24), SW_HIDE);
                                PostMessageW(hwnd, settings_window::SAVED, 0, 0);
                            }
                            Err(e) => label(a.detail, &format!("加入范围失败：{e}")),
                        }
                    }
                }
                25 => {
                    let mut detail = a.index_info.details();
                    if !a.hotkey_warning.is_empty() {
                        detail.push_str(&format!("\r\n\r\n{}", a.hotkey_warning));
                    }
                    let _ = preview_window::show_text(hwnd, "索引与快捷键诊断", detail);
                }

                100 => {
                    PostMessageW(hwnd, WM_HOTKEY, 0, 0);
                }
                101 => {
                    DestroyWindow(hwnd);
                    return 0;
                }
                16 => {
                    let path = selected(a).map(|e| e.path.clone());
                    if let Some(p) = path {
                        if !a.preview.is_null() && IsWindow(a.preview) != 0 {
                            DestroyWindow(a.preview);
                        }
                        match preview_window::show(hwnd, &p) {
                            Ok(h) => a.preview = h,
                            Err(e) => label(a.detail, &format!("预览失败：{e}")),
                        }
                    }
                }
                10 => action(a, false),
                11 => action(a, true),
                12 => {
                    if let Some(e) = selected(a) {
                        copy(&e.path);
                        label(a.detail, "已复制完整路径");
                    }
                }
                13 => {
                    if let Some(e) = selected(a) {
                        copy(&e.name);
                        label(a.detail, "已复制文件名");
                    }
                }
                14 => {
                    if !a.settings.is_null() && IsWindow(a.settings) != 0 {
                        ShowWindow(a.settings, SW_RESTORE);
                        SetForegroundWindow(a.settings);
                    } else {
                        a.settings = settings_window::show(hwnd);
                    }
                }
                15 => {
                    let _ = a.tx.send(Work::Refresh);
                    label(a.detail, "正在后台核对文件变化…");
                }
                _ => {}
            }
            0
        }
        WM_TIMER => {
            if w == 2 {
                if a.composing {
                    return 0;
                }
                KillTimer(hwnd, 2);
                normalize_edit(a.edit);
                KillTimer(hwnd, 2);
                search(a);
            } else {
                while let Ok(e) = a.rx.try_recv() {
                    match e {
                        Event::Status(info) => {
                            a.scan_status = info.summary();
                            a.index_info = info;
                            update_status(a);
                        }
                        Event::Hint(id, hint) => {
                            if id == a.latest.load(Ordering::Relaxed) {
                                a.hint = hint;
                                ShowWindow(
                                    GetDlgItem(hwnd, 19),
                                    if a.hint.clear_filters {
                                        SW_SHOW
                                    } else {
                                        SW_HIDE
                                    },
                                );
                                ShowWindow(
                                    GetDlgItem(hwnd, 24),
                                    if a.hint.add_folder.is_some() {
                                        SW_SHOW
                                    } else {
                                        SW_HIDE
                                    },
                                );
                            }
                        }
                        Event::Progress(s) => {
                            a.scan_status = s;
                            label(a.status, &a.scan_status);
                            if a.rows.is_empty() {
                                label(a.detail,"索引尚在建立，当前无结果不代表文件不存在；完整路径仍可直接查找。");
                            }
                        }
                        Event::Ready(n, s) => {
                            a.indexed = n;
                            a.scan_status = format!("索引完成 · {n} 项 · {s} 个位置不可读或为链接");
                        }
                        Event::Results(rows, total, ms, error, q, k, d, sort, id) => {
                            if id != a.latest.load(Ordering::Relaxed)
                                || sort != SendMessageW(a.sort, CB_GETCURSEL, 0, 0) as usize
                                || q != text(a.edit)
                                || k != SendMessageW(a.kind, CB_GETCURSEL, 0, 0) as usize
                                || d != [0, 1, 7, 30]
                                    [SendMessageW(a.period, CB_GETCURSEL, 0, 0) as usize]
                            {
                                continue;
                            }
                            let old = selected(a).map(|e| e.path.clone());
                            a.rows = rows;
                            for id in [10, 11, 12, 13, 16] {
                                EnableWindow(GetDlgItem(hwnd, id), i32::from(!a.rows.is_empty()));
                            }
                            for e in &a.rows {
                                let key = if e.dir {
                                    "<folder>".into()
                                } else {
                                    std::path::Path::new(&e.path)
                                        .extension()
                                        .unwrap_or_default()
                                        .to_string_lossy()
                                        .to_lowercase()
                                };
                                a.icons.entry(key.clone()).or_insert_with(|| {
                                    let mut info: SHFILEINFOW = std::mem::zeroed();
                                    SHGetFileInfoW(
                                        wide(&format!("file.{key}")).as_ptr(),
                                        if e.dir { 16 } else { 128 },
                                        &mut info,
                                        std::mem::size_of::<SHFILEINFOW>() as u32,
                                        SHGFI_ICON | SHGFI_LARGEICON | SHGFI_USEFILEATTRIBUTES,
                                    );
                                    info.hIcon
                                });
                            }

                            SendMessageW(a.list, WM_SETREDRAW, 0, 0);
                            SendMessageW(a.list, LB_RESETCONTENT, 0, 0);
                            for e in &a.rows {
                                let s = format!(
                                    "{}{}    —    {}",
                                    if e.dir { "[文件夹] " } else { "" },
                                    e.name,
                                    e.path
                                );
                                SendMessageW(a.list, LB_ADDSTRING, 0, wide(&s).as_ptr() as isize);
                            }

                            SendMessageW(
                                a.list,
                                LB_SETCURSEL,
                                old.as_ref()
                                    .and_then(|p| a.rows.iter().position(|e| &e.path == p))
                                    .unwrap_or(0),
                                0,
                            );
                            SendMessageW(a.list, WM_SETREDRAW, 1, 0);
                            InvalidateRect(a.list, null_mut(), 1);
                            label(
                                a.detail,
                                if !error.is_empty() {
                                    &error
                                } else if !a.hint.message.is_empty() {
                                    &a.hint.message
                                } else if a.rows.is_empty() && a.scan_status.contains("扫描") {
                                    "索引尚在建立，请等待扫描完成；完整路径仍可直接查找。"
                                } else if a.rows.is_empty() {
                                    "当前范围没有匹配项。请检查类型、时间筛选及“搜索范围”；完整路径不受这些限制。"
                                } else {
                                    &a.rows[0].path
                                },
                            );
                            a.query_stats = format!(
                                "匹配 {total} 项 / 显示 {} 项 · {:.1} ms",
                                a.rows.len(),
                                ms
                            );
                            update_status(a);
                        }
                    }
                }
            }
            0
        }
        WM_HOTKEY => {
            ShowWindow(hwnd, SW_RESTORE);
            SetForegroundWindow(hwnd);
            SetFocus(a.edit);
            SendMessageW(a.edit, EM_SETSEL, 0, -1);
            0
        }
        WM_CLOSE => {
            if a.tray_ok {
                ShowWindow(hwnd, SW_HIDE);
            } else {
                DestroyWindow(hwnd);
            }
            0
        }
        WM_DESTROY => {
            let _ = a.tx.send(Work::Stop);
            if let Some(worker) = a.engine_join.take() {
                let _ = worker.join();
            }
            KillTimer(hwnd, 1);
            if a.shortcut.active.is_some() {
                WindowsRegistration(hwnd).unregister(a.shortcut.active_id);
            }
            platform::tray_named(hwnd, NIM_DELETE, "Zel Find");
            for (_, icon) in a.icons.drain() {
                if !icon.is_null() {
                    DestroyIcon(icon);
                }
            }
            DeleteObject(a.font as _);
            DeleteObject(a.title_font as _);
            DeleteObject(a.path_font as _);
            DeleteObject(a.bg as _);
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, w, l),
    }
}
fn tray_title(a: &App) -> String {
    match a.shortcut.active {
        Some(k) => format!("Zel Find · {} 唤出", k.label()),
        None => "Zel Find · 快捷键不可用，单击托盘打开".into(),
    }
}
unsafe fn update_status(a: &App) {
    let subtitle = match a.shortcut.active {
        Some(k) => format!("文件名、拼音、完整路径，一搜就到。   {} 唤出", k.label()),
        None => "快捷键未注册：请从托盘打开，并在“设置范围”中修改组合键。".into(),
    };
    label(GetDlgItem(GetParent(a.edit), 21), &subtitle);
    label(
        a.status,
        &format!(
            "{}{}{}",
            a.scan_status,
            if a.query_stats.is_empty() {
                String::new()
            } else {
                format!(" · {}", a.query_stats)
            },
            if a.shortcut.active.is_none() {
                " · 快捷键冲突，详见诊断"
            } else {
                ""
            }
        ),
    );
}
unsafe fn apply_dpi(h: HWND, a: &mut App, d: u32) {
    let old = [a.font, a.path_font, a.title_font];
    a.font = theme::font_at(20, 400, d);
    a.path_font = theme::font_at(18, 400, d);
    a.title_font = theme::font_at(32, 600, d);
    for id in [1, 2, 3, 4, 7, 10, 11, 12, 13, 14, 15, 16, 19, 24, 25] {
        SendMessageW(GetDlgItem(h, id), WM_SETFONT, a.font as usize, 1);
    }
    for id in [5, 6, 21, 22, 23] {
        SendMessageW(GetDlgItem(h, id), WM_SETFONT, a.path_font as usize, 1);
    }
    SendMessageW(GetDlgItem(h, 20), WM_SETFONT, a.title_font as usize, 1);
    SendMessageW(a.list, LB_SETITEMHEIGHT, 0, dpi::scale(68, d) as isize);
    SendMessageW(
        h,
        WM_SETICON,
        ICON_SMALL as usize,
        platform::app_icon(dpi::scale(16, d)) as isize,
    );
    for font in old {
        DeleteObject(font as _);
    }
}
const COMPOSITION_MESSAGE: u32 = WM_APP + 44;
unsafe extern "system" fn search_edit_proc(
    h: HWND,
    msg: u32,
    w: WPARAM,
    l: LPARAM,
    id: usize,
    _: usize,
) -> LRESULT {
    match msg {
        WM_IME_STARTCOMPOSITION => {
            SendMessageW(GetParent(h), COMPOSITION_MESSAGE, 1, 0);
        }
        WM_IME_ENDCOMPOSITION => {
            SendMessageW(GetParent(h), COMPOSITION_MESSAGE, 0, 0);
        }
        WM_NCDESTROY => {
            RemoveWindowSubclass(h, Some(search_edit_proc), id);
        }
        _ => {}
    }
    DefSubclassProc(h, msg, w, l)
}
unsafe fn normalize_edit(edit: HWND) {
    let before = text(edit);
    let (mut start, mut end) = (0u32, 0u32);
    SendMessageW(
        edit,
        EM_GETSEL,
        &mut start as *mut u32 as usize,
        &mut end as *mut u32 as isize,
    );
    let (after, start, end) = zel_find::input::normalize_selection(&before, start, end);
    if after != before {
        label(edit, &after);
        SendMessageW(edit, EM_SETSEL, start as usize, end as isize);
    }
}
fn main() {
    unsafe {
        if std::env::args().any(|s| s == "--quit") {
            let h = FindWindowW(wide("ZelFindRust").as_ptr(), null_mut());
            if !h.is_null() {
                PostMessageW(h, WM_COMMAND, 101, 0);
            }
            return;
        }
        let render = std::env::args().any(|s| s == "--render-preview");
        let ole = windows::Win32::System::Ole::OleInitialize(None).is_ok();
        let mutex = CreateMutexW(
            null_mut(),
            0,
            wide(if render {
                "Local\\ZelFind.DesignPreview"
            } else {
                "Local\\ZelFind.Rust.v1"
            })
            .as_ptr(),
        );
        if GetLastError() == ERROR_ALREADY_EXISTS {
            let h = FindWindowW(wide("ZelFindRust").as_ptr(), null_mut());
            if !h.is_null() && !std::env::args().any(|s| s == "--background") {
                ShowWindow(h, SW_RESTORE);
                SetForegroundWindow(h);
            }
            return;
        }
        let _mutex = mutex;
        if windows_sys::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(
            windows_sys::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        ) == 0
        {
            SetProcessDPIAware();
        }
        if render {
            if let Some(d) = std::env::args().find_map(|s| {
                s.strip_prefix("--render-dpi=")
                    .and_then(|s| s.parse::<u32>().ok())
            }) {
                dpi::set_preview(d);
            }
        }
        let instance = GetModuleHandleW(null_mut());
        let mut wc: WNDCLASSW = std::mem::zeroed();
        wc.lpfnWndProc = Some(proc);
        wc.hInstance = instance;
        wc.lpszClassName = wide(if render {
            "ZelFindRustDesign"
        } else {
            "ZelFindRust"
        })
        .leak()
        .as_ptr();
        wc.hCursor = LoadCursorW(null_mut(), IDC_ARROW);
        wc.hIcon = platform::app_icon(GetSystemMetrics(SM_CXICON));
        wc.hbrBackground = (COLOR_WINDOW + 1) as _;
        RegisterClassW(&wc);
        let h = CreateWindowExW(
            0,
            wc.lpszClassName,
            wide(concat!("Zel Find ", env!("CARGO_PKG_VERSION"), " · Rust")).as_ptr(),
            WS_OVERLAPPEDWINDOW,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            1060,
            820,
            null_mut(),
            null_mut(),
            instance,
            null_mut(),
        );
        SendMessageW(
            h,
            WM_SETICON,
            ICON_SMALL as usize,
            platform::app_icon(GetSystemMetrics(SM_CXSMICON)) as isize,
        );
        let (tx, rx) = mpsc::channel();
        let (ev, events) = mpsc::channel();
        let roots = roots();
        let r = roots.clone();
        let t = tx.clone();
        let latest = Arc::new(AtomicU64::new(0));
        let worker_latest = latest.clone();
        let engine_stop = Arc::new(AtomicBool::new(false));
        let worker_stop = engine_stop.clone();
        let engine_join = if !render {
            Some(std::thread::spawn(move || {
                engine_managed(
                    r,
                    t,
                    rx,
                    ev,
                    config_dir(),
                    Control {
                        latest: worker_latest,
                        stop: worker_stop,
                        ..Default::default()
                    },
                )
            }))
        } else {
            None
        };
        let heading = control(h, "STATIC", "Zel Find", 0, 20);
        dpi::move_window(heading, 28, 20, 650, 38, 1);
        control(h, "STATIC", "文件名、拼音、完整路径，一搜就到。", 0, 21);
        control(h, "STATIC", "搜索文件", 0, 22);
        control(h, "STATIC", "搜索结果", 0, 23);
        let edit = control(h, "EDIT", "", WS_TABSTOP | ES_AUTOHSCROLL as u32, 1);
        SetWindowSubclass(edit, Some(search_edit_proc), 1, 0);
        let list = control(
            h,
            "LISTBOX",
            "",
            WS_VSCROLL
                | WS_TABSTOP
                | LBS_NOTIFY as u32
                | LBS_OWNERDRAWFIXED as u32
                | LBS_HASSTRINGS as u32,
            2,
        );
        let kind = control(h, "COMBOBOX", "", WS_TABSTOP | CBS_DROPDOWNLIST as u32, 3);
        for s in ["全部类型", "文件夹", "CAD 图纸", "文档", "图片", "应用"] {
            SendMessageW(kind, CB_ADDSTRING, 0, wide(s).as_ptr() as isize);
        }
        SendMessageW(kind, CB_SETCURSEL, 0, 0);
        let period = control(h, "COMBOBOX", "", WS_TABSTOP | CBS_DROPDOWNLIST as u32, 4);
        for s in ["所有时间", "最近 24 小时", "近 7 天", "近 30 天"] {
            SendMessageW(period, CB_ADDSTRING, 0, wide(s).as_ptr() as isize);
        }
        SendMessageW(period, CB_SETCURSEL, 0, 0);
        let sort = control(h, "COMBOBOX", "", WS_TABSTOP | CBS_DROPDOWNLIST as u32, 7);
        for s in ["最相关", "最近修改", "文件名"] {
            SendMessageW(sort, CB_ADDSTRING, 0, wide(s).as_ptr() as isize);
        }
        SendMessageW(sort, CB_SETCURSEL, 0, 0);
        for (id, s) in [
            (10, "打开文件"),
            (11, "定位文件夹"),
            (12, "复制路径"),
            (13, "复制文件名"),
            (14, "设置范围"),
            (15, "刷新"),
            (16, "预览"),
            (19, "清除筛选"),
            (24, "加入搜索范围"),
            (25, "诊断详情"),
        ] {
            control(h, "BUTTON", s, WS_TABSTOP | BS_OWNERDRAW as u32, id);
        }
        let detail = control(
            h,
            "STATIC",
            "输入文件名、.dwg 或粘贴完整路径；Enter 打开，Ctrl+Enter 定位",
            0,
            5,
        );
        let status = control(h, "STATIC", "正在读取索引…", 0, 6);
        let font = theme::font_for(h, 20, 400);
        let path_font = theme::font_for(h, 18, 400);
        let title_font = theme::font_for(h, 32, 600);
        let bg = CreateSolidBrush(theme::BG);
        for id in [
            1, 2, 3, 4, 5, 6, 7, 10, 11, 12, 13, 14, 15, 16, 19, 24, 25, 20, 21, 22, 23,
        ] {
            SendMessageW(GetDlgItem(h, id), WM_SETFONT, font as usize, 1);
        }
        SendMessageW(heading, WM_SETFONT, title_font as usize, 1);
        for id in [5, 6, 21, 22, 23] {
            SendMessageW(GetDlgItem(h, id), WM_SETFONT, path_font as usize, 1);
        }
        SendMessageW(
            edit,
            EM_SETCUEBANNER,
            0,
            wide("输入文件名、拼音，或粘贴完整路径…").as_ptr() as isize,
        );
        SendMessageW(list, LB_SETITEMHEIGHT, 0, dpi::px(h, 68) as isize);
        let mut shortcut = HotkeyState::inactive(hotkey::load(&config_dir()));
        let mut hotkey_warning = String::new();
        if !render {
            if let Err(e) = shortcut.activate(&mut WindowsRegistration(h)) {
                hotkey_warning = format!("{e} 请用托盘打开，或在设置中修改。");
            }
        }
        ShowWindow(GetDlgItem(h, 19), SW_HIDE);
        ShowWindow(GetDlgItem(h, 24), SW_HIDE);
        let a = Box::new(App {
            edit,
            list,
            status,
            detail,
            kind,
            period,
            sort,
            latest,
            icons: HashMap::new(),
            tray_ok: false,
            preview: null_mut(),
            drag_start: None,
            tx,
            rx: events,
            rows: vec![],
            indexed: 0,
            scan_status: "正在扫描".into(),
            font,
            title_font,
            path_font,
            bg,
            settings: null_mut(),
            shortcut,
            hotkey_warning,
            engine_stop,
            engine_join,
            index_info: IndexStatus::default(),
            hint: SearchHint::default(),
            query_stats: String::new(),
            composing: false,
        });
        SetWindowLongPtrW(h, GWLP_USERDATA, Box::into_raw(a) as isize);
        dpi::initial(h, 1060, 820);
        SendMessageW(h, WM_SIZE, 0, 0);
        SetTimer(h, 1, 100, None);
        if render {
            design_preview::render(h).expect("offline preview failed");
            DestroyWindow(h);
            CloseHandle(mutex);
            if ole {
                windows::Win32::System::Ole::OleUninitialize();
            }
            return;
        }
        app(h).tray_ok = platform::tray_named(h, NIM_ADD, &tray_title(app(h)));
        if !std::env::args().any(|s| s == "--background") || !app(h).tray_ok {
            ShowWindow(h, SW_SHOW);
        }
        SetFocus(edit);
        if let Some(q) = std::env::args().nth(1).filter(|s| s != "--background") {
            label(edit, &q);
        }
        search(app(h));
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            if msg.hwnd == app(h).list {
                if msg.message == WM_LBUTTONDOWN {
                    app(h).drag_start = Some(msg.pt);
                }
                if msg.message == WM_LBUTTONUP {
                    app(h).drag_start = None;
                }
                if msg.message == WM_MOUSEMOVE && (msg.wParam & 1) != 0 {
                    if let Some(p) = app(h).drag_start {
                        if (msg.pt.x - p.x).abs() > GetSystemMetrics(SM_CXDRAG)
                            || (msg.pt.y - p.y).abs() > GetSystemMetrics(SM_CYDRAG)
                        {
                            app(h).drag_start = None;
                            let path = selected(app(h)).map(|e| e.path.clone());
                            if let Some(path) = path {
                                ReleaseCapture();
                                if let Err(e) = platform::drag(h, &path) {
                                    label(app(h).detail, &format!("拖放未完成：{e}"));
                                }
                                continue;
                            }
                        }
                    }
                }
            }
            if !app(h).settings.is_null()
                && IsWindow(app(h).settings) != 0
                && (msg.hwnd == app(h).settings || IsChild(app(h).settings, msg.hwnd) != 0)
            {
                if IsDialogMessageW(app(h).settings, &msg) == 0 {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                continue;
            }
            if !app(h).preview.is_null()
                && (msg.hwnd == app(h).preview || IsChild(app(h).preview, msg.hwnd) != 0)
            {
                if msg.message == WM_KEYDOWN && msg.wParam == 27 {
                    DestroyWindow(app(h).preview);
                    app(h).preview = null_mut();
                    continue;
                }
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
                continue;
            }

            if msg.message == WM_KEYDOWN {
                let a = app(h);
                let key = msg.wParam as u32;
                if key == 13 {
                    action(a, GetKeyState(0x11) < 0);
                    continue;
                }
                if key == 27 {
                    ShowWindow(h, if a.tray_ok { SW_HIDE } else { SW_MINIMIZE });
                    continue;
                }
                if (key == 38 || key == 40) && msg.hwnd == a.edit {
                    SetFocus(a.list);
                    SendMessageW(a.list, LB_SETCURSEL, 0, 0);
                    continue;
                }
                if key == 32 && msg.hwnd == a.list {
                    PostMessageW(h, WM_COMMAND, 16, 0);
                    continue;
                }
                if key == 0x43 && GetKeyState(0x11) < 0 && msg.hwnd == a.list {
                    if let Some(e) = selected(a) {
                        copy(&e.path);
                    }
                    continue;
                }
            }
            if IsDialogMessageW(h, &msg) == 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        CloseHandle(mutex);
        if ole {
            windows::Win32::System::Ole::OleUninitialize();
        }
    }
}
