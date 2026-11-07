use std::{
    fs,
    sync::mpsc::{self, Receiver},
    time::{Duration, Instant},
};
use zel_find::{
    core::Entry,
    engine::{engine, load_cache, Event, Work},
};
fn wait(events: &Receiver<Event>, pred: impl Fn(&[Entry]) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(12);
    loop {
        let e = events
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("watcher did not update within 12 seconds");
        if let Event::Results(rows, _, _, _, _, _, _, _, _) = e {
            if pred(&rows) {
                return;
            }
        }
    }
}
#[test]
fn live_files_and_directory_lifecycle() {
    let base = std::env::temp_dir().join(format!("zelfind-live-{}", std::process::id()));
    let root = base.join("files");
    fs::create_dir_all(&root).unwrap();
    let (tx, rx) = mpsc::channel();
    let (ev, events) = mpsc::channel();
    let t = tx.clone();
    let r = root.clone();
    let data = base.join("data");
    let handle = std::thread::spawn(move || engine(vec![r], t, rx, ev, data));
    wait(&events, |_| true);
    let file = root.join("新增方案.md");
    fs::write(&file, "one").unwrap();
    let name = file.to_string_lossy();
    wait(&events, |r| r.iter().any(|e| e.path == name));
    let renamed = root.join("改名方案.md");
    fs::rename(&file, &renamed).unwrap();
    let newname = renamed.to_string_lossy();
    wait(&events, |r| {
        r.iter().any(|e| e.path == newname) && r.iter().all(|e| e.path != name)
    });
    let folder = root.join("目录A");
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("子文件.txt"), "x").unwrap();
    wait(&events, |r| {
        r.iter()
            .any(|e| e.path == folder.join("子文件.txt").to_string_lossy())
    });
    let moved = root.join("目录B");
    fs::rename(&folder, &moved).unwrap();
    wait(&events, |r| {
        r.iter()
            .any(|e| e.path == moved.join("子文件.txt").to_string_lossy())
            && r.iter().all(|e| !e.path.contains("目录A"))
    });
    fs::remove_dir_all(&moved).unwrap();
    fs::remove_file(&renamed).unwrap();
    wait(&events, |r| r.is_empty());
    tx.send(Work::Stop).unwrap();
    handle.join().unwrap();
    assert!(base.starts_with(std::env::temp_dir()));
    fs::remove_dir_all(base).unwrap();
}
#[test]
fn corrupt_cache_and_scope_change() {
    let base = std::env::temp_dir().join(format!("zelfind-cache-{}", std::process::id()));
    fs::create_dir_all(&base).unwrap();
    let file = base.join("index.bin");
    let roots = vec![base.join("scope")];
    fs::write(&file, b"corrupt").unwrap();
    assert!(load_cache(&file, &roots).is_empty());
    let e = Entry {
        path: "a".into(),
        lower: "a".into(),
        name: "a".into(),
        modified: 0,
        dir: false,
        roman: String::new(),
        initials: String::new(),
    };
    fs::write(
        &file,
        bincode::serialize(&(roots.clone(), vec![e])).unwrap(),
    )
    .unwrap();
    assert_eq!(load_cache(&file, &roots).len(), 1);
    assert!(load_cache(&file, &[base.join("other")]).is_empty());
    fs::remove_dir_all(base).unwrap();
}
#[test]
fn candidate_cache_invalidates_on_live_rename() {
    use std::sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    };
    use zel_find::engine::engine_controlled;
    let base = std::env::temp_dir().join(format!("zelfind-narrow-{}", std::process::id()));
    let root = base.join("files");
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("方案.md"), "a").unwrap();
    fs::write(root.join("方法.md"), "b").unwrap();
    let (tx, rx) = mpsc::channel();
    let (ev, events) = mpsc::channel();
    let latest = Arc::new(AtomicU64::new(0));
    let l = latest.clone();
    let t = tx.clone();
    let r = root.clone();
    let data = base.join("data");
    let worker = std::thread::spawn(move || engine_controlled(vec![r], t, rx, ev, data, l));
    wait(&events, |r| r.len() == 2);
    fn result(events: &Receiver<Event>, id: u64) -> Vec<Entry> {
        let deadline = Instant::now() + Duration::from_secs(12);
        loop {
            let e = events
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap();
            if let Event::Results(rows, _, _, _, _, _, _, _, actual) = e {
                if actual == id {
                    return rows;
                }
            }
        }
    }
    latest.store(1, Ordering::Relaxed);
    tx.send(Work::QueryV2("fa".into(), 0, 0, 0, 1)).unwrap();
    assert_eq!(result(&events, 1).len(), 2);
    latest.store(2, Ordering::Relaxed);
    tx.send(Work::QueryV2("fangan".into(), 0, 0, 0, 2)).unwrap();
    assert_eq!(result(&events, 2).len(), 1);
    fs::rename(root.join("方案.md"), root.join("方案新版.md")).unwrap();
    wait(&events, |r| {
        r.iter().any(|e| e.name == "方案新版.md") && r.iter().all(|e| e.name != "方案.md")
    });
    latest.store(3, Ordering::Relaxed);
    tx.send(Work::QueryV2("fa".into(), 0, 0, 1, 3)).unwrap();
    assert_eq!(result(&events, 3).len(), 2);
    tx.send(Work::Stop).unwrap();
    worker.join().unwrap();
    fs::remove_dir_all(base).unwrap();
}
