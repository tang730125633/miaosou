use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{SystemTime, UNIX_EPOCH},
};
use zel_find::{
    core::*,
    diagnostics,
    hotkey::{self, Hotkey, HotkeyState, Registration},
};
struct Temp(PathBuf);
impl Temp {
    fn new(label: &str) -> Self {
        let p = std::env::temp_dir().join(format!(
            "zel05-{label}-{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&p).unwrap();
        Self(p)
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        assert!(self.0.starts_with(std::env::temp_dir()));
        let _ = fs::remove_dir_all(&self.0);
    }
}
#[derive(Default)]
struct Fake {
    active: HashMap<i32, Hotkey>,
    blocked: Option<Hotkey>,
    operations: Vec<String>,
}
impl Registration for Fake {
    fn register(&mut self, id: i32, key: Hotkey) -> Result<(), String> {
        self.operations.push(format!("register:{id}"));
        if self.blocked == Some(key) {
            return Err("occupied".into());
        }
        self.active.insert(id, key);
        Ok(())
    }
    fn unregister(&mut self, id: i32) {
        self.operations.push(format!("unregister:{id}"));
        self.active.remove(&id);
    }
}
#[test]
fn hotkey_conflict_and_save_failure_preserve_old() {
    let mut backend = Fake::default();
    let mut state = HotkeyState::inactive(Hotkey::default());
    state.activate(&mut backend).unwrap();
    let next = Hotkey {
        modifiers: 6,
        key: 75,
    };
    backend.blocked = Some(next);
    assert!(state.change(next, &mut backend, |_| Ok(())).is_err());
    assert_eq!(state.active, Some(Hotkey::default()));
    assert_eq!(backend.active.len(), 1);
    backend.blocked = None;
    assert!(state
        .change(next, &mut backend, |_| Err("disk full".into()))
        .is_err());
    assert_eq!(backend.active.get(&1), Some(&Hotkey::default()));
    assert!(!backend.active.contains_key(&2));
}
#[test]
fn successful_hotkey_registers_before_releasing_and_restarts() {
    let t = Temp::new("key");
    let mut backend = Fake::default();
    let mut state = HotkeyState::inactive(Hotkey::default());
    state.activate(&mut backend).unwrap();
    let next = Hotkey {
        modifiers: 6,
        key: 75,
    };
    backend.operations.clear();
    state
        .change(next, &mut backend, |k| hotkey::save(&t.0, k))
        .unwrap();
    assert_eq!(backend.operations, ["register:2", "unregister:1"]);
    assert_eq!(hotkey::load(&t.0), next);
    assert_eq!(state.active, Some(next));
    state
        .change(Hotkey::default(), &mut backend, |k| hotkey::save(&t.0, k))
        .unwrap();
    assert_eq!(hotkey::load(&t.0), Hotkey::default());
    fs::write(hotkey::settings_path(&t.0), "bad").unwrap();
    assert_eq!(hotkey::load(&t.0), Hotkey::default());
}
#[test]
fn startup_conflict_is_explicit_and_can_recover() {
    let mut backend = Fake {
        blocked: Some(Hotkey::default()),
        ..Default::default()
    };
    let mut state = HotkeyState::inactive(Hotkey::default());
    assert!(state.activate(&mut backend).is_err());
    assert_eq!(state.active, None);
    let next = Hotkey {
        modifiers: 7,
        key: 80,
    };
    state.change(next, &mut backend, |_| Ok(())).unwrap();
    assert_eq!(state.active, Some(next));
    assert!(!Hotkey {
        modifiers: 0,
        key: 65
    }
    .valid());
}
#[test]
fn no_result_hints_explain_scope_exclusion_and_scanning() {
    let t = Temp::new("hints");
    let file = t.0.join("方案.md");
    fs::write(&file, "x").unwrap();
    let q = file.to_string_lossy();
    let h = diagnostics::explain(&q, &[], &[t.0.join("other")], &[], false, 0, 0);
    assert_eq!(h.add_folder, Some(t.0.clone()));
    let h = diagnostics::explain(&q, &[], &[], std::slice::from_ref(&t.0), false, 0, 0);
    assert!(h.message.contains("排除"));
    assert!(h.add_folder.is_none());
    let h = diagnostics::explain("找不到", &[], &[], &[], true, 0, 0);
    assert!(h.message.contains("不完整"));
    assert!(!h.message.contains("不存在"));
    let h = diagnostics::explain("找不到", &[], &[], &[], false, 2, 7);
    assert!(h.clear_filters);
    let h = diagnostics::explain(
        &t.0.join("missing.txt").to_string_lossy(),
        &[],
        &[],
        &[],
        false,
        0,
        0,
    );
    assert!(h.message.contains("路径当前不存在"));
}
#[test]
fn scan_reports_missing_roots_and_cancels_in_progress() {
    let t = Temp::new("scan");
    let stop = Arc::new(AtomicBool::new(false));
    let missing = t.0.join("missing");
    let report = scan_detailed(std::slice::from_ref(&missing), &[], &stop, |_| {});
    assert_eq!(report.skipped, 1);
    assert!(report.issues[0].contains("missing"));
    let files = t.0.join("files");
    fs::create_dir(&files).unwrap();
    for i in 0..5100 {
        fs::write(files.join(format!("{i}.txt")), b"").unwrap();
    }
    let report = scan_detailed(&[files], &[], &stop, |_| {
        stop.store(true, Ordering::Relaxed)
    });
    assert!(report.cancelled);
    assert_eq!(report.rows.len(), 5000);
}
#[test]
fn scope_specific_cache_and_cancelled_write() {
    let t = Temp::new("cache");
    let a = vec![PathBuf::from(r"D:\a")];
    let b = vec![PathBuf::from(r"D:\b")];
    let pa = zel_find::engine::cache_path(&t.0, &a, &[]);
    let pb = zel_find::engine::cache_path(&t.0, &b, &[]);
    assert_ne!(pa, pb);
    assert_ne!(
        pa,
        zel_find::engine::cache_path(&t.0, &a, &[PathBuf::from(r"D:\a\skip")])
    );
    fs::write(&pa, "old").unwrap();
    assert!(zel_find::engine::save_cache(&pa, &a, &[], None, &AtomicBool::new(true)).is_err());
    assert_eq!(fs::read_to_string(pa).unwrap(), "old");
    assert!(!Path::new(&pb).exists());
}
