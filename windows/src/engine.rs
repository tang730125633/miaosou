use crate::core::*;
use notify::{RecursiveMode, Watcher};
use std::{
    collections::HashSet,
    fs,
    path::PathBuf,
    sync::mpsc::{self, Receiver, Sender},
    time::{Duration, Instant},
};
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}
pub enum Work {
    Query(String, usize, u64),
    QueryV2(String, usize, u64, usize, u64),
    Ready(Vec<Entry>, usize),
    Refresh,
    Stop,
    Changes(Vec<PathBuf>),
}
pub enum Event {
    Progress(String),
    Results(
        Vec<Entry>,
        usize,
        f64,
        String,
        String,
        usize,
        u64,
        usize,
        u64,
    ),
    Ready(usize, usize),
}
fn start_scan(roots: Vec<PathBuf>, tx: Sender<Work>, ev: Sender<Event>, exclusions: Vec<PathBuf>) {
    std::thread::spawn(move || {
        let (rows, skipped) = scan_with_exclusions(&roots, &exclusions, |n| {
            let _ = ev.send(Event::Progress(format!(
                "正在扫描 · 已发现 {n} 项，仍可粘贴完整路径查找"
            )));
        });
        let _ = tx.send(Work::Ready(rows, skipped));
    });
}
pub fn engine(
    roots: Vec<PathBuf>,
    tx: Sender<Work>,
    rx: Receiver<Work>,
    ev: Sender<Event>,
    data_dir: PathBuf,
) {
    engine_controlled(
        roots,
        tx,
        rx,
        ev,
        data_dir,
        std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0)),
    );
}
pub fn engine_controlled(
    roots: Vec<PathBuf>,
    tx: Sender<Work>,
    rx: Receiver<Work>,
    ev: Sender<Event>,
    data_dir: PathBuf,
    latest: std::sync::Arc<std::sync::atomic::AtomicU64>,
) {
    let exclusions = crate::settings::exclusions(&data_dir);
    let notify_tx = tx.clone();
    let ignored = data_dir.clone();
    let mut watcher =
        notify::recommended_watcher(move |r: notify::Result<notify::Event>| match r {
            Ok(e) => {
                if !matches!(e.kind, notify::EventKind::Access(_)) {
                    let paths = e
                        .paths
                        .into_iter()
                        .filter(|p| !p.starts_with(&ignored))
                        .collect::<Vec<_>>();
                    if !paths.is_empty() {
                        let _ = notify_tx.send(Work::Changes(paths));
                    }
                }
            }
            Err(_) => {
                let _ = notify_tx.send(Work::Refresh);
            }
        })
        .ok();
    let mut failed = 0;
    for root in &roots {
        if watcher
            .as_mut()
            .is_none_or(|w| w.watch(root, RecursiveMode::Recursive).is_err())
        {
            failed += 1;
        }
    }
    if failed > 0 {
        let _ = ev.send(Event::Progress(format!(
            "{failed} 个位置无法实时监听，定期核对仍启用"
        )));
    }
    let cache = data_dir.join("index-v3.bin");
    let mut rows = load_cache(&cache, &roots);
    rows.retain(|e| !path_excluded(std::path::Path::new(&e.path), &exclusions));
    let mut query_now = (String::new(), 0, 0, 0, 0);
    let mut previous: Option<(String, usize, u64, usize, Vec<usize>)> = None;
    let mut scanning = true;
    let mut scan_again = false;
    let mut pending = HashSet::new();
    let mut last_scan = Instant::now();
    start_scan(roots.clone(), tx.clone(), ev.clone(), exclusions.clone());
    loop {
        let work = match rx.recv_timeout(Duration::from_secs(2)) {
            Ok(w) => w,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if last_scan.elapsed() > Duration::from_secs(600) && !scanning {
                    scanning = true;
                    last_scan = Instant::now();
                    start_scan(roots.clone(), tx.clone(), ev.clone(), exclusions.clone());
                }
                continue;
            }
            Err(_) => break,
        };
        match work {
            Work::Stop => break,
            Work::Query(q, k, d) => {
                query_now = (
                    q,
                    k,
                    d,
                    0,
                    latest.load(std::sync::atomic::Ordering::Relaxed),
                )
            }
            Work::QueryV2(q, k, d, sort, id) => query_now = (q, k, d, sort, id),
            Work::Ready(r, s) => {
                previous = None;
                rows = r;
                apply_changes(&mut rows, pending.drain().collect(), &exclusions);
                scanning = false;
                last_scan = Instant::now();
                let _ = ev.send(Event::Ready(rows.len(), s));
                if let Ok(bytes) = bincode::serialize(&(roots.clone(), &rows)) {
                    let _ = fs::create_dir_all(&data_dir);
                    let temp = cache.with_extension("tmp");
                    if fs::write(&temp, bytes).is_ok() {
                        unsafe {
                            windows_sys::Win32::Storage::FileSystem::MoveFileExW(
                                wide(&temp.to_string_lossy()).as_ptr(),
                                wide(&cache.to_string_lossy()).as_ptr(),
                                3,
                            );
                        }
                    }
                }
                if scan_again {
                    scan_again = false;
                    scanning = true;
                    start_scan(roots.clone(), tx.clone(), ev.clone(), exclusions.clone());
                }
            }
            Work::Refresh => {
                if scanning {
                    scan_again = true;
                } else {
                    scanning = true;
                    start_scan(roots.clone(), tx.clone(), ev.clone(), exclusions.clone());
                }
            }
            Work::Changes(paths) => {
                previous = None;
                let paths: Vec<_> = paths
                    .into_iter()
                    .filter(|p| !excluded(p) && !path_excluded(p, &exclusions))
                    .collect();
                if paths.is_empty() {
                    continue;
                }
                if scanning {
                    pending.extend(paths.iter().cloned());
                    if pending.len() > 20_000 {
                        pending.clear();
                        scan_again = true;
                    }
                }
                apply_changes(&mut rows, paths, &exclusions);
            }
        }
        let start = Instant::now();
        let (q, k, d, sort, id) = &query_now;
        let normalized = q.to_lowercase();
        let narrowed = previous.as_ref().filter(|(old, pk, pd, ps, _)| {
            *pk == *k
                && *pd == 0
                && *d == 0
                && *ps == *sort
                && simple_literal(old)
                && simple_literal(&normalized)
                && normalized.starts_with(old)
        });
        let result = search(
            &rows,
            q,
            *k,
            *d,
            *sort,
            narrowed.map(|x| x.4.as_slice()),
            || latest.load(std::sync::atomic::Ordering::Relaxed) != *id,
        );
        if latest.load(std::sync::atomic::Ordering::Relaxed) != *id {
            continue;
        }
        let (entries, total, error) = match result {
            Ok(r) => {
                previous = if simple_literal(&normalized) && *d == 0 {
                    Some((normalized, *k, *d, *sort, r.candidates))
                } else {
                    None
                };
                (r.entries, r.total, String::new())
            }
            Err(e) => {
                previous = None;
                (vec![], 0, e)
            }
        };
        let _ = ev.send(Event::Results(
            entries,
            total,
            start.elapsed().as_secs_f64() * 1000.0,
            error,
            q.clone(),
            *k,
            *d,
            *sort,
            *id,
        ));
    }
}

fn apply_changes(rows: &mut Vec<Entry>, paths: Vec<PathBuf>, exclusions: &[PathBuf]) {
    let paths: HashSet<_> = paths
        .into_iter()
        .filter(|p| !excluded(p) && !path_excluded(p, exclusions))
        .collect();
    for p in paths {
        let key = p.to_string_lossy().to_lowercase();
        let prefix = format!("{}\\", key.trim_end_matches('\\'));
        rows.retain(|e| e.lower != key && !e.lower.starts_with(&prefix));
        use std::os::windows::fs::MetadataExt;
        if std::fs::symlink_metadata(&p).is_ok_and(|m| m.file_attributes() & 0x400 != 0) {
            continue;
        }
        if let Some(e) = Entry::read(&p) {
            let dir = e.dir;
            rows.push(e);
            if dir {
                rows.extend(scan_with_exclusions(&[p], exclusions, |_| {}).0);
            }
        }
    }
}

pub fn load_cache(path: &std::path::Path, roots: &[PathBuf]) -> Vec<Entry> {
    use bincode::Options;
    if fs::metadata(path).map_or(true, |m| m.len() > 256 * 1024 * 1024) {
        return vec![];
    }
    fs::read(path)
        .ok()
        .and_then(|b| {
            bincode::DefaultOptions::new()
                .with_fixint_encoding()
                .with_limit(256 * 1024 * 1024)
                .reject_trailing_bytes()
                .deserialize::<(Vec<PathBuf>, Vec<Entry>)>(&b)
                .ok()
        })
        .filter(|(r, _)| r == roots)
        .map(|(_, r)| r)
        .unwrap_or_default()
}
