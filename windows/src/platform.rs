use std::{path::Path, ptr::null_mut};
use windows_sys::Win32::{
    Foundation::*,
    System::Registry::*,
    UI::{Shell::*, WindowsAndMessaging::*},
};
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}
pub const TRAY_MESSAGE: u32 = WM_APP + 18;
/// # Safety
/// hwnd must be a live window owned by the calling UI thread.
pub unsafe fn tray(hwnd: HWND, op: u32) -> bool {
    tray_named(hwnd, op, "Zel Find")
}
/// # Safety
/// hwnd must be a live window owned by the calling UI thread.
pub unsafe fn tray_named(hwnd: HWND, op: u32, title: &str) -> bool {
    let mut n: NOTIFYICONDATAW = std::mem::zeroed();
    n.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    n.hWnd = hwnd;
    n.uID = 1;
    n.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    n.uCallbackMessage = TRAY_MESSAGE;
    n.hIcon = app_icon(16);
    let mut tip: Vec<u16> = title.encode_utf16().take(126).collect();
    tip.push(0);
    n.szTip[..tip.len()].copy_from_slice(&tip);
    Shell_NotifyIconW(op, &n) != 0
}
pub fn startup_command(exe: &Path) -> String {
    format!("\"{}\" --background", exe.display())
}
/// # Safety
/// Call on Windows; this routine uses only internally owned registry handles.
pub unsafe fn startup_enabled() -> bool {
    let mut key = std::ptr::null_mut();
    if RegOpenKeyExW(
        HKEY_CURRENT_USER,
        wide("Software\\Microsoft\\Windows\\CurrentVersion\\Run").as_ptr(),
        0,
        KEY_QUERY_VALUE,
        &mut key,
    ) != 0
    {
        return false;
    }
    let mut size = 0;
    let result = RegQueryValueExW(
        key,
        wide("ZelFindRust").as_ptr(),
        null_mut(),
        null_mut(),
        null_mut(),
        &mut size,
    );
    RegCloseKey(key);
    result == 0
}
/// # Safety
/// Call on Windows after the user has requested this setting change.
pub unsafe fn set_startup(enable: bool) -> Result<(), String> {
    let exe = if enable {
        Some(std::env::current_exe().map_err(|e| e.to_string())?)
    } else {
        None
    };
    let mut key = null_mut();
    let code = RegCreateKeyExW(
        HKEY_CURRENT_USER,
        wide("Software\\Microsoft\\Windows\\CurrentVersion\\Run").as_ptr(),
        0,
        null_mut(),
        0,
        KEY_SET_VALUE,
        null_mut(),
        &mut key,
        null_mut(),
    );
    if code != 0 {
        return Err(format!("不能修改登录启动设置：{code}"));
    }
    let result = if enable {
        let cmd = wide(&startup_command(exe.as_ref().unwrap()));
        RegSetValueExW(
            key,
            wide("ZelFindRust").as_ptr(),
            0,
            REG_SZ,
            cmd.as_ptr() as _,
            (cmd.len() * 2) as u32,
        )
    } else {
        RegDeleteValueW(key, wide("ZelFindRust").as_ptr())
    };
    RegCloseKey(key);
    if result == 0 || (!enable && result == 2) {
        Ok(())
    } else {
        Err(format!("设置失败：{result}"))
    }
}
/// # Safety
/// The calling thread must have initialized OLE and retain the returned object on that thread.
pub unsafe fn data_object(
    path: &str,
) -> windows::core::Result<windows::Win32::System::Com::IDataObject> {
    use windows::{
        core::PCWSTR,
        Win32::{System::Com::IBindCtx, UI::Shell::*},
    };
    let item: IShellItem =
        SHCreateItemFromParsingName(PCWSTR(wide(path).as_ptr()), None::<&IBindCtx>)?;
    item.BindToHandler(None::<&IBindCtx>, &BHID_DataObject)
}
/// # Safety
/// Initialize OLE on this UI thread; hwnd must remain valid through the modal drag operation.
pub unsafe fn drag(hwnd: HWND, path: &str) -> Result<(), String> {
    use windows::Win32::{
        Foundation::HWND as WH,
        System::Ole::{IDropSource, DROPEFFECT_COPY},
        UI::Shell::SHDoDragDrop,
    };
    let data = data_object(path).map_err(|e| e.to_string())?;
    SHDoDragDrop(WH(hwnd), &data, None::<&IDropSource>, DROPEFFECT_COPY)
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// # Safety
/// Call from the application UI thread; the returned icon is shared and must not be destroyed.
pub unsafe fn app_icon(size: i32) -> HICON {
    let module = windows_sys::Win32::System::LibraryLoader::GetModuleHandleW(null_mut());
    let icon = LoadImageW(
        module,
        std::ptr::without_provenance::<u16>(1),
        IMAGE_ICON,
        size,
        size,
        LR_SHARED,
    ) as HICON;
    if icon.is_null() {
        LoadIconW(null_mut(), IDI_APPLICATION)
    } else {
        icon
    }
}
