#![windows_subsystem = "windows"]
mod design_preview;
mod preview_window;
mod settings_window;
mod theme;
use std::collections::HashMap;
use std::sync::{
    atomic::{AtomicU64, Ordering},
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
use zel_find::engine::{engine_controlled, Event, Work};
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
    hotkey: bool,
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
        if locate {
            ShellExecuteW(
                null_mut(),
                wide("open").as_ptr(),
                wide("explorer.exe").as_ptr(),
                wide(&format!("/select,\"{}\"", e.path)).as_ptr(),
                null_mut(),
                SW_SHOWNORMAL,
            );
        } else {
            ShellExecuteW(
                null_mut(),
                wide("open").as_ptr(),
                wide(&e.path).as_ptr(),
                null_mut(),
                null_mut(),
                SW_SHOWNORMAL,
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
        a.tray_ok = platform::tray(hwnd, NIM_ADD);
        return 0;
    }
    match msg {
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
            info.ptMinTrackSize.x = 950;
            info.ptMinTrackSize.y = 680;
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
                r.left += 12;
                r.top += 7;
                r.bottom = r.top + 25;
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
                                item.rcItem.top + 15,
                                *icon,
                                32,
                                32,
                                0,
                                null_mut(),
                                DI_NORMAL,
                            );
                            r.left += 42;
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
                r.top += 25;
                r.bottom = item.rcItem.bottom - 4;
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
            let _ = a.tx.send(Work::Stop);
            let (tx, rx) = mpsc::channel();
            let (ev, events) = mpsc::channel();
            let roots = roots();
            let t = tx.clone();
            let latest = a.latest.clone();
            std::thread::spawn(move || engine_controlled(roots, t, rx, ev, config_dir(), latest));
            a.tx = tx;
            a.rx = events;
            a.scan_status = "正在按新范围扫描".into();
            label(a.detail, "设置已应用；可以继续在这里搜索文件。");
            search(a);
            0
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
                    left: 22,
                    top: 112,
                    right: r.right - 22,
                    bottom: 164,
                },
                0xFFFFFF,
                theme::BORDER,
                14,
            );
            theme::round(
                dc,
                RECT {
                    left: 22,
                    top: 246,
                    right: r.right - 22,
                    bottom: r.bottom - 174,
                },
                0xFFFFFF,
                theme::BORDER,
                14,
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
            let width = r.right;
            let height = r.bottom;
            MoveWindow(GetDlgItem(hwnd, 20), 28, 20, width - 240, 38, 1);
            MoveWindow(GetDlgItem(hwnd, 21), 28, 62, width - 60, 25, 1);
            MoveWindow(GetDlgItem(hwnd, 22), 28, 90, 200, 22, 1);
            MoveWindow(GetDlgItem(hwnd, 14), width - 160, 24, 132, 40, 1);
            MoveWindow(a.edit, 36, 120, width - 72, 36, 1);
            MoveWindow(a.kind, 28, 180, 165, 300, 1);
            MoveWindow(a.period, 207, 180, 165, 300, 1);
            MoveWindow(a.sort, 386, 180, 165, 300, 1);
            MoveWindow(GetDlgItem(hwnd, 23), 28, 220, 200, 22, 1);
            MoveWindow(a.list, 28, 252, width - 56, (height - 432).max(80), 1);
            MoveWindow(a.detail, 28, height - 164, width - 56, 52, 1);
            for (id, x, ww) in [
                (10, 28, 120),
                (16, 160, 120),
                (11, 292, 140),
                (12, 444, 120),
                (13, 576, 140),
            ] {
                MoveWindow(GetDlgItem(hwnd, id), x, height - 98, ww, 42, 1);
            }
            MoveWindow(GetDlgItem(hwnd, 15), width - 146, height - 98, 118, 42, 1);
            MoveWindow(a.status, 28, height - 42, width - 56, 30, 1);
            InvalidateRect(hwnd, null_mut(), 1);
            0
        }
        WM_COMMAND => {
            let id = w & 0xffff;
            let event = (w >> 16) & 0xffff;
            if id == 1 && event == EN_CHANGE as usize {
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
                KillTimer(hwnd, 2);
                search(a);
            } else {
                while let Ok(e) = a.rx.try_recv() {
                    match e {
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
                                } else if a.rows.is_empty() && a.scan_status.contains("扫描") {
                                    "索引尚在建立，请等待扫描完成；完整路径仍可直接查找。"
                                } else if a.rows.is_empty() {
                                    "当前范围没有匹配项。请检查类型、时间筛选及“搜索范围”；完整路径不受这些限制。"
                                } else {
                                    &a.rows[0].path
                                },
                            );
                            label(
                                a.status,
                                &format!(
                                    "{} · 匹配 {} 项 / 显示 {} 项 · {:.1} ms",
                                    a.scan_status,
                                    total,
                                    a.rows.len(),
                                    ms
                                ),
                            );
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
            KillTimer(hwnd, 1);
            if a.hotkey {
                UnregisterHotKey(hwnd, 1);
            }
            platform::tray(hwnd, NIM_DELETE);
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
        SetProcessDPIAware();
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
        if !render {
            std::thread::spawn(move || {
                engine_controlled(r, t, rx, ev, config_dir(), worker_latest)
            });
        }
        let heading = control(h, "STATIC", "Zel Find", 0, 20);
        MoveWindow(heading, 28, 20, 650, 38, 1);
        control(h, "STATIC", "文件名、拼音、完整路径，一搜就到。", 0, 21);
        control(h, "STATIC", "搜索文件", 0, 22);
        control(h, "STATIC", "搜索结果", 0, 23);
        let edit = control(h, "EDIT", "", WS_TABSTOP | ES_AUTOHSCROLL as u32, 1);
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
        let font = theme::font(20, 400);
        let path_font = theme::font(18, 400);
        let title_font = theme::font(32, 600);
        let bg = CreateSolidBrush(theme::BG);
        for id in [
            1, 2, 3, 4, 5, 6, 7, 10, 11, 12, 13, 14, 15, 16, 20, 21, 22, 23,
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
        SendMessageW(list, LB_SETITEMHEIGHT, 0, 68);
        let hotkey =
            !render && RegisterHotKey(h, 1, MOD_CONTROL | MOD_ALT | MOD_NOREPEAT, 0x20) != 0;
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
            hotkey,
        });
        SetWindowLongPtrW(h, GWLP_USERDATA, Box::into_raw(a) as isize);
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
        app(h).tray_ok = platform::tray(h, NIM_ADD);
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
