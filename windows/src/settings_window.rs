use crate::theme;
use std::{path::PathBuf, ptr::null_mut};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    System::LibraryLoader::*,
    UI::{Controls::*, WindowsAndMessaging::*},
};
use zel_find::{
    core::{config_dir, direct_path, roots},
    platform, settings,
};
pub const SAVED: u32 = WM_APP + 42;
struct State {
    owner: HWND,
    edit: HWND,
    list: HWND,
    hint: HWND,
    roots: Vec<PathBuf>,
    excluded: Vec<PathBuf>,
    exclude: bool,
    font: HFONT,
    title_font: HFONT,
    bg: HBRUSH,
    dirty: bool,
}
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}
unsafe fn label(h: HWND, s: &str) {
    SetWindowTextW(h, wide(s).as_ptr());
}
unsafe fn text(h: HWND) -> String {
    let n = GetWindowTextLengthW(h);
    let mut b = vec![0; n as usize + 1];
    GetWindowTextW(h, b.as_mut_ptr(), b.len() as i32);
    String::from_utf16_lossy(&b[..n as usize])
}
unsafe fn child(h: HWND, class: &str, title: &str, style: u32, id: usize, font: HFONT) -> HWND {
    let w = CreateWindowExW(
        0,
        wide(class).as_ptr(),
        wide(title).as_ptr(),
        WS_CHILD | WS_VISIBLE | style,
        0,
        0,
        10,
        10,
        h,
        id as _,
        GetModuleHandleW(null_mut()),
        null_mut(),
    );
    SendMessageW(w, WM_SETFONT, font as usize, 1);
    w
}
unsafe fn list(s: &State) {
    SendMessageW(s.list, LB_RESETCONTENT, 0, 0);
    let paths = if s.exclude { &s.excluded } else { &s.roots };
    for p in paths {
        SendMessageW(
            s.list,
            LB_ADDSTRING,
            0,
            wide(&p.to_string_lossy()).as_ptr() as isize,
        );
    }
    SendMessageW(s.list, LB_SETHORIZONTALEXTENT, 2200, 0);
    label(
        s.hint,
        if s.exclude {
            "这里的目录不会进入普通搜索。移除排除项，不会删除文件。"
        } else {
            "这里只管理要收录的目录。文件搜索始终在主窗口进行。"
        },
    );
    InvalidateRect(GetDlgItem(GetParent(s.list), 401), null_mut(), 1);
    InvalidateRect(GetDlgItem(GetParent(s.list), 402), null_mut(), 1);
}
unsafe fn save(s: &mut State) -> bool {
    if s.roots.is_empty() {
        label(s.hint, "请至少保留一个搜索目录。");
        return false;
    }
    match settings::save_scope(&config_dir(), &s.roots, &s.excluded) {
        Ok(()) => {
            s.dirty = false;
            PostMessageW(s.owner, SAVED, 0, 0);
            true
        }
        Err(e) => {
            label(s.hint, &format!("保存失败：{e}"));
            false
        }
    }
}
unsafe extern "system" fn proc(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let ptr = GetWindowLongPtrW(h, GWLP_USERDATA) as *mut State;
    if ptr.is_null() {
        return DefWindowProcW(h, msg, w, l);
    }
    let s = &mut *ptr;
    match msg {
        WM_GETMINMAXINFO => {
            let i = &mut *(l as *mut MINMAXINFO);
            i.ptMinTrackSize.x = 780;
            i.ptMinTrackSize.y = 580;
            0
        }
        WM_ERASEBKGND => {
            let mut r: RECT = std::mem::zeroed();
            GetClientRect(h, &mut r);
            FillRect(w as HDC, &r, s.bg);
            1
        }
        WM_CTLCOLORSTATIC | WM_CTLCOLORBTN => {
            SetTextColor(w as HDC, theme::MUTED);
            SetBkColor(w as HDC, theme::BG);
            s.bg as isize
        }
        WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX => {
            SetTextColor(w as HDC, theme::INK);
            SetBkColor(w as HDC, 0xFFFFFF);
            GetStockObject(WHITE_BRUSH) as isize
        }
        WM_DRAWITEM => {
            let i = &*(l as *const DRAWITEMSTRUCT);
            theme::button(
                i,
                i.CtlID == 408 || (i.CtlID == 401 && !s.exclude) || (i.CtlID == 402 && s.exclude),
                s.font,
            );
            1
        }
        WM_SIZE => {
            let mut r: RECT = std::mem::zeroed();
            GetClientRect(h, &mut r);
            let (width, height) = (r.right, r.bottom);
            for (id, x, y, ww, hh) in [
                (400, 24, 20, width - 48, 36),
                (401, 24, 72, 150, 38),
                (402, 186, 72, 150, 38),
                (411, 24, 124, width - 48, 24),
                (403, 24, 156, width - 192, 38),
                (405, width - 156, 154, 132, 42),
                (404, 24, 212, width - 48, height - 364),
                (407, 24, height - 142, width - 48, 42),
                (410, 24, height - 90, 220, 32),
                (406, 24, height - 48, 150, 36),
                (409, width - 272, height - 48, 112, 36),
                (408, width - 148, height - 48, 124, 36),
            ] {
                MoveWindow(GetDlgItem(h, id), x, y, ww, hh, 1);
            }
            0
        }
        WM_COMMAND => {
            let id = w & 0xffff;
            match id {
                401 | 402 => {
                    s.exclude = id == 402;
                    list(s);
                }
                405 => match direct_path(&text(s.edit)) {
                    Some(p) if p.is_dir() => {
                        let paths = if s.exclude {
                            &mut s.excluded
                        } else {
                            &mut s.roots
                        };
                        if paths.iter().any(|x| {
                            x.to_string_lossy()
                                .eq_ignore_ascii_case(&p.to_string_lossy())
                        }) {
                            label(s.hint, "这个目录已经在列表中。");
                        } else {
                            paths.push(p);
                            s.dirty = true;
                            list(s);
                            label(s.edit, "");
                            label(s.hint, "目录已加入草稿；点击“保存并应用”后生效。");
                        }
                    }
                    _ => label(s.hint, "请输入存在的完整文件夹路径，例如 D:\\项目。"),
                },
                406 => {
                    let i = SendMessageW(s.list, LB_GETCURSEL, 0, 0);
                    let paths = if s.exclude {
                        &mut s.excluded
                    } else {
                        &mut s.roots
                    };
                    if i >= 0 && (i as usize) < paths.len() {
                        if !s.exclude && paths.len() == 1 {
                            label(s.hint, "请至少保留一个搜索目录。");
                        } else {
                            paths.remove(i as usize);
                            s.dirty = true;
                            list(s);
                            label(s.hint, "已从草稿移除；保存后生效，磁盘文件不会删除。");
                        }
                    }
                }
                408 => {
                    if save(s) {
                        DestroyWindow(h);
                    }
                }
                409 | 2 => {
                    PostMessageW(h, WM_CLOSE, 0, 0);
                }
                410 => {
                    let on =
                        SendMessageW(GetDlgItem(h, 410), BM_GETCHECK, 0, 0) == BST_CHECKED as isize;
                    if let Err(e) = platform::set_startup(on) {
                        SendMessageW(
                            GetDlgItem(h, 410),
                            BM_SETCHECK,
                            if on { BST_UNCHECKED } else { BST_CHECKED } as usize,
                            0,
                        );
                        label(s.hint, &e);
                    } else {
                        label(
                            s.hint,
                            if on {
                                "登录 Windows 后将后台启动；此开关立即生效。"
                            } else {
                                "已关闭登录启动；此开关立即生效。"
                            },
                        );
                    }
                }
                _ => {}
            }
            0
        }
        WM_CLOSE => {
            if s.dirty {
                let choice = MessageBoxW(
                    h,
                    wide("搜索范围有未保存的修改。是否保存后关闭？").as_ptr(),
                    wide("保存搜索范围").as_ptr(),
                    MB_YESNOCANCEL | MB_ICONQUESTION,
                );
                if choice == IDCANCEL {
                    return 0;
                }
                if choice == IDYES && !save(s) {
                    return 0;
                }
            }
            DestroyWindow(h);
            0
        }
        WM_NCDESTROY => {
            let s = Box::from_raw(ptr);
            DeleteObject(s.font as _);
            DeleteObject(s.title_font as _);
            DeleteObject(s.bg as _);
            SetWindowLongPtrW(h, GWLP_USERDATA, 0);
            DefWindowProcW(h, msg, w, l)
        }
        _ => DefWindowProcW(h, msg, w, l),
    }
}
pub unsafe fn show(owner: HWND) -> HWND {
    create(owner, true)
}
pub unsafe fn create(owner: HWND, visible: bool) -> HWND {
    let class = wide("ZelFindSettings");
    let instance = GetModuleHandleW(null_mut());
    let bg = CreateSolidBrush(theme::BG);
    let wc = WNDCLASSW {
        lpfnWndProc: Some(proc),
        hInstance: instance,
        lpszClassName: class.as_ptr(),
        hCursor: LoadCursorW(null_mut(), IDC_ARROW),
        hIcon: platform::app_icon(32),
        hbrBackground: GetStockObject(WHITE_BRUSH) as _,
        ..std::mem::zeroed()
    };
    RegisterClassW(&wc);
    let h = CreateWindowExW(
        0,
        class.as_ptr(),
        wide("设置 · 搜索范围与排除目录").as_ptr(),
        WS_OVERLAPPEDWINDOW,
        CW_USEDEFAULT,
        CW_USEDEFAULT,
        900,
        680,
        owner,
        null_mut(),
        instance,
        null_mut(),
    );
    if h.is_null() {
        DeleteObject(bg as _);
        return h;
    }
    let font = theme::font(20, 400);
    let title_font = theme::font(28, 600);
    child(h, "STATIC", "设置搜索范围", 0, 400, title_font);
    for (id, t) in [
        (401, "搜索目录"),
        (402, "排除目录"),
        (405, "添加文件夹"),
        (406, "移除所选目录"),
        (408, "保存并应用"),
        (409, "关闭"),
    ] {
        child(h, "BUTTON", t, WS_TABSTOP | BS_OWNERDRAW as u32, id, font);
    }
    child(h, "STATIC", "文件夹路径（不是搜索词）", 0, 411, font);
    let edit = child(
        h,
        "EDIT",
        "",
        WS_BORDER | WS_TABSTOP | ES_AUTOHSCROLL as u32,
        403,
        font,
    );
    SendMessageW(
        edit,
        EM_SETCUEBANNER,
        0,
        wide("例如 D:\\项目 或 C:\\Users\\…\\Documents").as_ptr() as isize,
    );
    let listbox = child(
        h,
        "LISTBOX",
        "",
        WS_BORDER | WS_VSCROLL | WS_HSCROLL | WS_TABSTOP | LBS_NOTIFY as u32,
        404,
        font,
    );
    let hint = child(h, "STATIC", "", 0, 407, font);
    let startup = child(
        h,
        "BUTTON",
        "登录 Windows 后启动",
        WS_TABSTOP | BS_AUTOCHECKBOX as u32,
        410,
        font,
    );
    SendMessageW(
        startup,
        BM_SETCHECK,
        if platform::startup_enabled() {
            BST_CHECKED
        } else {
            BST_UNCHECKED
        } as usize,
        0,
    );
    let s = Box::new(State {
        owner,
        edit,
        list: listbox,
        hint,
        roots: roots(),
        excluded: settings::exclusions(&config_dir()),
        exclude: false,
        font,
        title_font,
        bg,
        dirty: false,
    });
    SetWindowLongPtrW(h, GWLP_USERDATA, Box::into_raw(s) as isize);
    list(&*(GetWindowLongPtrW(h, GWLP_USERDATA) as *const State));
    SendMessageW(h, WM_SIZE, 0, 0);
    if visible {
        ShowWindow(h, SW_SHOW);
    }
    h
}
