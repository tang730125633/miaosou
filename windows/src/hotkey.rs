use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hotkey {
    pub modifiers: u32,
    pub key: u32,
}
impl Default for Hotkey {
    fn default() -> Self {
        Self {
            modifiers: 3,
            key: 32,
        }
    }
}
impl Hotkey {
    pub fn valid(self) -> bool {
        self.modifiers != 0
            && self.modifiers & !7 == 0
            && self.modifiers & 3 != 0
            && (self.key == 32 || (65..=90).contains(&self.key) || (112..=123).contains(&self.key))
    }
    pub fn label(self) -> String {
        let mut parts = vec![];
        if self.modifiers & 2 != 0 {
            parts.push("Ctrl".to_string());
        }
        if self.modifiers & 1 != 0 {
            parts.push("Alt".to_string());
        }
        if self.modifiers & 4 != 0 {
            parts.push("Shift".to_string());
        }
        parts.push(match self.key {
            32 => "空格".into(),
            112..=123 => format!("F{}", self.key - 111),
            65..=90 => (self.key as u8 as char).to_string(),
            _ => "?".into(),
        });
        parts.join("＋")
    }
}
pub fn load(dir: &Path) -> Hotkey {
    fs::read_to_string(dir.join("hotkey.txt"))
        .ok()
        .and_then(|s| {
            let mut p = s.trim_start_matches('\u{feff}').split_whitespace();
            let k = Hotkey {
                modifiers: p.next()?.parse().ok()?,
                key: p.next()?.parse().ok()?,
            };
            (p.next().is_none() && k.valid()).then_some(k)
        })
        .unwrap_or_default()
}
pub fn save(dir: &Path, key: Hotkey) -> Result<(), String> {
    if !key.valid() {
        return Err("快捷键组合无效".into());
    }
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let path = dir.join("hotkey.txt");
    let temp = dir.join("hotkey.tmp");
    let mut f = fs::File::create(&temp).map_err(|e| e.to_string())?;
    writeln!(f, "{} {}", key.modifiers, key.key).map_err(|e| e.to_string())?;
    f.sync_all().map_err(|e| e.to_string())?;
    drop(f);
    atomic_move(&temp, &path).map_err(|e| e.to_string())
}
pub fn atomic_move(from: &Path, to: &Path) -> std::io::Result<()> {
    let wide = |p: &Path| {
        p.as_os_str()
            .to_string_lossy()
            .encode_utf16()
            .chain(Some(0))
            .collect::<Vec<_>>()
    };
    if unsafe {
        windows_sys::Win32::Storage::FileSystem::MoveFileExW(
            wide(from).as_ptr(),
            wide(to).as_ptr(),
            9,
        )
    } == 0
    {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}
pub trait Registration {
    fn register(&mut self, id: i32, key: Hotkey) -> Result<(), String>;
    fn unregister(&mut self, id: i32);
}
pub struct HotkeyState {
    pub configured: Hotkey,
    pub active: Option<Hotkey>,
    pub active_id: i32,
}
impl HotkeyState {
    pub fn inactive(key: Hotkey) -> Self {
        Self {
            configured: key,
            active: None,
            active_id: 1,
        }
    }
    pub fn activate(&mut self, backend: &mut impl Registration) -> Result<(), String> {
        backend.register(self.active_id, self.configured)?;
        self.active = Some(self.configured);
        Ok(())
    }
    pub fn change(
        &mut self,
        next: Hotkey,
        backend: &mut impl Registration,
        persist: impl FnOnce(Hotkey) -> Result<(), String>,
    ) -> Result<(), String> {
        if !next.valid() {
            return Err("快捷键组合无效".into());
        }
        if self.active == Some(next) {
            persist(next)?;
            self.configured = next;
            return Ok(());
        }
        let id = if self.active_id == 1 { 2 } else { 1 };
        backend.register(id, next)?;
        if let Err(e) = persist(next) {
            backend.unregister(id);
            return Err(e);
        }
        if self.active.is_some() {
            backend.unregister(self.active_id);
        }
        self.active_id = id;
        self.configured = next;
        self.active = Some(next);
        Ok(())
    }
}
pub fn settings_path(dir: &Path) -> PathBuf {
    dir.join("hotkey.txt")
}
