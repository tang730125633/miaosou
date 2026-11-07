use std::{
    fs,
    path::PathBuf,
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc::{self, Receiver, Sender},
        Arc,
    },
    thread::JoinHandle,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use zel_find::{
    core::Entry,
    engine::{self, Control, Event, Timing, Work},
};
struct Harness {
    base: PathBuf,
    root: PathBuf,
    tx: Sender<Work>,
    events: Receiver<Event>,
    control: Control,
    worker: Option<JoinHandle<()>>,
}
impl Harness {
    fn new(timing: Timing) -> Self {
        let base = std::env::temp_dir().join(format!(
            "zel05-engine-{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let root = base.join("files");
        fs::create_dir_all(&root).unwrap();
        let (tx, rx) = mpsc::channel();
        let (ev, events) = mpsc::channel();
        let control = Control {
            timing,
            ..Default::default()
        };
        let c = control.clone();
        let t = tx.clone();
        let r = root.clone();
        let data = base.join("data");
        let worker = Some(std::thread::spawn(move || {
            engine::engine_managed(vec![r], t, rx, ev, data, c)
        }));
        Self {
            base,
            root,
            tx,
            events,
            control,
            worker,
        }
    }
    fn wait(&self, pred: impl Fn(&Event) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            let event = self
                .events
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .expect("engine timeout");
            if pred(&event) {
                return;
            }
        }
    }
    fn ready(&self) {
        self.wait(|e| matches!(e,Event::Status(s)if s.scans_completed>=1));
    }
}
impl Drop for Harness {
    fn drop(&mut self) {
        let _ = self.tx.send(Work::Stop);
        if let Some(w) = self.worker.take() {
            w.join().unwrap();
        }
        assert!(self.base.starts_with(std::env::temp_dir()));
        let _ = fs::remove_dir_all(&self.base);
    }
}
fn fast() -> Timing {
    Timing {
        reconcile: Duration::from_secs(60),
        batch: Duration::from_millis(25),
        cache_idle: Duration::from_millis(50),
        cache_max: Duration::from_millis(200),
    }
}
fn has(rows: &[Entry], name: &str) -> bool {
    rows.iter().any(|r| r.name == name)
}
#[test]
fn updates_are_batched_persisted_and_restored_before_exit() {
    let h = Harness::new(fast());
    h.ready();
    let file = h.root.join("latest.md");
    for i in 0..40 {
        fs::write(&file, format!("{i}")).unwrap();
    }
    h.wait(|e| matches!(e,Event::Results(r,..)if has(r,"latest.md")&&r.len()==1));
    let cache = engine::cache_path(&h.base.join("data"), std::slice::from_ref(&h.root), &[]);
    let deadline = Instant::now() + Duration::from_secs(5);
    while !has(
        &engine::load_cache(&cache, std::slice::from_ref(&h.root)),
        "latest.md",
    ) {
        assert!(Instant::now() < deadline, "incremental cache did not save");
        std::thread::sleep(Duration::from_millis(25));
    }
    let last_checked = fs::read_to_string(cache.with_extension("checked")).unwrap();
    assert!(!last_checked.is_empty());
    let renamed = h.root.join("renamed.md");
    fs::rename(&file, &renamed).unwrap();
    h.wait(|e| matches!(e,Event::Results(r,..)if has(r,"renamed.md")&&!has(r,"latest.md")));
}
#[test]
fn reconcile_runs_even_with_nonstop_work() {
    let mut timing = fast();
    timing.reconcile = Duration::from_millis(100);
    let h = Harness::new(timing);
    h.ready();
    let tx = h.tx.clone();
    let sender = std::thread::spawn(move || {
        let end = Instant::now() + Duration::from_millis(700);
        while Instant::now() < end {
            let _ = tx.send(Work::Query("x".into(), 0, 0));
            std::thread::sleep(Duration::from_millis(2));
        }
    });
    let end = Instant::now() + Duration::from_millis(650);
    let mut max = 0;
    while Instant::now() < end {
        if let Ok(Event::Status(s)) = h.events.recv_timeout(Duration::from_millis(20)) {
            max = max.max(s.scans_completed);
        }
    }
    sender.join().unwrap();
    assert!(max >= 3, "periodic check waited for queue idle: {max}");
}
#[test]
fn hidden_matches_offer_clear_filter_and_no_scope_auto_write() {
    let h = Harness::new(fast());
    h.ready();
    fs::write(h.root.join("方案.md"), "x").unwrap();
    h.wait(|e| matches!(e,Event::Results(r,..)if has(r,"方案.md")));
    h.control.latest.store(1, Ordering::Relaxed);
    h.tx.send(Work::QueryV2("方案".into(), 2, 0, 0, 1)).unwrap();
    h.wait(
        |e| matches!(e,Event::Hint(1,hint)if hint.clear_filters&&hint.message.contains("隐藏了 1")),
    );
    assert!(!h.base.join("data/folders.txt").exists());
    h.control.latest.store(2, Ordering::Relaxed);
    h.tx.send(Work::QueryV2("方案".into(), 0, 0, 0, 2)).unwrap();
    h.wait(|e| matches!(e,Event::Results(r,1,_,_,_,_,_,_,2)if has(r,"方案.md")));
}
#[test]
fn unavailable_watch_is_exposed() {
    let base = std::env::temp_dir().join(format!("zel05-missing-{}", std::process::id()));
    let (tx, rx) = mpsc::channel();
    let (ev, events) = mpsc::channel();
    let t = tx.clone();
    let missing = base.join("does-not-exist");
    let data = base.join("data");
    let latest = Arc::new(AtomicU64::new(0));
    let worker = std::thread::spawn(move || {
        engine::engine_controlled(vec![missing], t, rx, ev, data, latest)
    });
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Event::Status(s) = events
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .unwrap()
        {
            if s.scans_completed > 0 {
                assert_eq!(s.watcher_failures.len(), 1);
                assert_eq!(s.skipped, 1);
                assert!(!s.issues.is_empty());
                break;
            }
        }
    }
    tx.send(Work::Stop).unwrap();
    worker.join().unwrap();
    if base.exists() {
        fs::remove_dir_all(base).unwrap();
    }
}
#[test]
fn restart_uses_recent_cache_then_reconciles_disk() {
    let base = std::env::temp_dir().join(format!("zel05-restart-{}", std::process::id()));
    let root = base.join("files");
    let data = base.join("data");
    fs::create_dir_all(&root).unwrap();
    let file = root.join("closed-time-delete.md");
    fs::write(&file, "x").unwrap();
    let rows = vec![Entry::read(&file).unwrap()];
    let cache = engine::cache_path(&data, std::slice::from_ref(&root), &[]);
    engine::save_cache(
        &cache,
        std::slice::from_ref(&root),
        &rows,
        None,
        &std::sync::atomic::AtomicBool::new(false),
    )
    .unwrap();
    fs::remove_file(&file).unwrap();
    let (tx, rx) = mpsc::channel();
    let (ev, events) = mpsc::channel();
    let t = tx.clone();
    let worker = std::thread::spawn(move || engine::engine(vec![root], t, rx, ev, data));
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut cached = false;
    loop {
        if let Event::Status(s) = events
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .unwrap()
        {
            if s.scans_completed == 0 && s.indexed == 1 {
                cached = true;
            }
            if s.scans_completed > 0 {
                assert_eq!(s.indexed, 0);
                break;
            }
        }
    }
    assert!(cached, "saved index was not restored before scan");
    tx.send(Work::Stop).unwrap();
    worker.join().unwrap();
    fs::remove_dir_all(base).unwrap();
}
#[test]
fn large_change_burst_converges_without_ghosts_or_duplicates() {
    let h = Harness::new(fast());
    h.ready();
    for i in 0..400 {
        fs::write(h.root.join(format!("item-{i}.md")), "x").unwrap();
    }
    for i in 0..200 {
        fs::rename(
            h.root.join(format!("item-{i}.md")),
            h.root.join(format!("renamed-{i}.md")),
        )
        .unwrap();
    }
    for i in 200..300 {
        fs::remove_file(h.root.join(format!("item-{i}.md"))).unwrap();
    }
    let expected: std::collections::HashSet<_> =
        zel_find::core::scan(std::slice::from_ref(&h.root), |_| {})
            .0
            .into_iter()
            .map(|e| e.lower)
            .collect();
    assert_eq!(expected.len(), 300);
    h.wait(|e| match e {
        Event::Results(rows, ..) => {
            rows.len() == expected.len()
                && rows
                    .iter()
                    .map(|e| e.lower.clone())
                    .collect::<std::collections::HashSet<_>>()
                    == expected
        }
        _ => false,
    });
}
#[test]
fn repeated_case_variant_events_do_not_duplicate_files() {
    let h = Harness::new(fast());
    h.ready();
    let file = h.root.join("Case-Test.md");
    fs::write(&file, "x").unwrap();
    let lower = PathBuf::from(file.to_string_lossy().to_lowercase());
    for _ in 0..30 {
        h.tx.send(Work::Changes(vec![file.clone(), lower.clone()]))
            .unwrap();
    }
    h.wait(|e|matches!(e,Event::Results(rows,..)if rows.len()==1&&rows[0].lower==zel_find::core::path_key(&file)));
}
#[test]
fn shutdown_flushes_dirty_changes_before_returning() {
    let mut timing = fast();
    timing.cache_idle = Duration::from_secs(60);
    timing.cache_max = Duration::from_secs(60);
    let mut h = Harness::new(timing);
    h.ready();
    let file = h.root.join("exit-flush.md");
    fs::write(&file, "x").unwrap();
    h.wait(|e| matches!(e,Event::Results(rows,..)if has(rows,"exit-flush.md")));
    h.tx.send(Work::Stop).unwrap();
    h.worker.take().unwrap().join().unwrap();
    let path = engine::cache_path(&h.base.join("data"), std::slice::from_ref(&h.root), &[]);
    assert!(has(
        &engine::load_cache(&path, std::slice::from_ref(&h.root)),
        "exit-flush.md"
    ));
}
