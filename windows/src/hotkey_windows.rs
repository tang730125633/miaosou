use crate::hotkey::{Hotkey, Registration};
use windows_sys::Win32::{
    Foundation::{GetLastError, HWND},
    UI::Input::KeyboardAndMouse::{RegisterHotKey, UnregisterHotKey, MOD_NOREPEAT},
};
pub struct WindowsRegistration(pub HWND);
impl Registration for WindowsRegistration {
    fn register(&mut self, id: i32, key: Hotkey) -> Result<(), String> {
        if unsafe { RegisterHotKey(self.0, id, key.modifiers | MOD_NOREPEAT, key.key) } == 0 {
            let e = unsafe { GetLastError() };
            Err(format!(
                "快捷键 {} 无法注册（错误 {e}），可能已被其他程序占用。",
                key.label()
            ))
        } else {
            Ok(())
        }
    }
    fn unregister(&mut self, id: i32) {
        unsafe {
            UnregisterHotKey(self.0, id);
        }
    }
}
