use crate::{
    core::*,
    diagnostics::{self, SearchHint},
};
use notify::{RecursiveMode, Watcher};
use std::{
    collections::HashSet,
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
        mpsc::{self, Receiver, Sender},
        Arc, Mutex,
    },
    thread::JoinHandle,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

pub enum Work {
    Query(String, usize, u64),
    QueryV2(String, usize, u64, usize, u64),
    Scanned(u64, ScanReport),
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
    Hint(u64, SearchHint),
    Status(IndexStatus),
}
#[derive(Clone, Debug, Default)]
pub struct IndexStatus {
    pub scanning: bool,
    pub indexed: usize,
    pub scanned: usize,
    pub watcher_failures: Vec<String>,
    pub skipped: usize,
    pub issues: Vec<String>,
    pub last_checked: Option<u64>,
    pub scans_completed: u64,
    pub cache_error: Option<String>,
}
impl IndexStatus {
    pub fn summary(&self) -> String {
        let checked = self
            .last_checked
            .map(|t| {
                let age = epoch().saturating_sub(t);
                if age < 60 {
                    "刚刚".into()
                } else {
                    format!("{} 分钟前", age / 60)
                }
            })
            .unwrap_or_else(|| "尚未完成".into());
        format!(
            "{} · {} 项 · {} · 上次核对：{}{}",
            if self.scanning {
                "扫描已发现"
            } else {
                "索引就绪"
            },
            if self.scanning {
                self.scanned
            } else {
                self.indexed
            },
            if self.watcher_failures.is_empty() {
                "监听正常".into()
            } else {
                format!("{} 处无法监听", self.watcher_failures.len())
            },
            checked,
            if self.cache_error.is_some() {
                " · 缓存保存失败"
            } else {
                ""
            }
        )
    }
    pub fn details(&self) -> String {
        let mut s = format!(
            "{}\r\n\r\n扫描中不可读或跳过的链接：{} 项。\r\n",
            self.summary(),
            self.skipped
        );
        if !self.watcher_failures.is_empty() {
            s.push_str("\r\n无法监听：\r\n");
            s.push_str(&self.watcher_failures.join("\r\n"));
        }
        if !self.issues.is_empty() {
            s.push_str("\r\n\r\n扫描详情（最多显示 100 项）：\r\n");
            s.push_str(&self.issues.join("\r\n"));
        }
        if let Some(e) = &self.cache_error {
            s.push_str(&format!("\r\n\r\n缓存错误：{e}"));
        }
        s.push_str("\r\n\r\n被主动排除的目录不扫描。网络/离线磁盘的读取可能受系统超时影响。");
        s
    }
}
fn epoch() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
#[derive(Clone)]
pub struct Timing {
    pub reconcile: Duration,
    pub batch: Duration,
    pub cache_idle: Duration,
    pub cache_max: Duration,
}
impl Default for Timing {
    fn default() -> Self {
        Self {
            reconcile: Duration::from_secs(600),
            batch: Duration::from_millis(150),
            cache_idle: Duration::from_secs(2),
            cache_max: Duration::from_secs(30),
        }
    }
}
#[derive(Clone)]
pub struct Control {
    pub latest: Arc<AtomicU64>,
    pub stop: Arc<AtomicBool>,
    pub timing: Timing,
}
impl Default for Control {
    fn default() -> Self {
        Self {
            latest: Arc::new(AtomicU64::new(0)),
            stop: Arc::new(AtomicBool::new(false)),
            timing: Timing::default(),
        }
    }
}
#[derive(Default)]
struct Pending {
    paths: HashSet<PathBuf>,
    first: Option<Instant>,
    overflow: bool,
}
impl Pending {
    fn add(&mut self, paths: Vec<PathBuf>) {
        for p in paths {
            if excluded(&p) {
                continue;
            }
            self.first.get_or_insert_with(Instant::now);
            if self.paths.len() < 20_000 {
                self.paths.insert(p);
            } else {
                self.overflow = true;
            }
        }
    }
}
fn start_scan(
    roots: Vec<PathBuf>,
    exclusions: Vec<PathBuf>,
    tx: Sender<Work>,
    ev: Sender<Event>,
    stop: Arc<AtomicBool>,
    generation: u64,
    progress: Arc<AtomicUsize>,
) -> JoinHandle<()> {
    std::thread::spawn(move || {
        let report = scan_detailed(&roots, &exclusions, &stop, |n| {
            progress.store(n, Ordering::Relaxed);
            if !stop.load(Ordering::Relaxed) {
                let _ = ev.send(Event::Progress(format!(
                    "正在扫描 · 已发现 {n} 项，当前结果可能不完整"
                )));
            }
        });
        if !stop.load(Ordering::Relaxed) {
            let _ = tx.send(Work::Scanned(generation, report));
        }
    })
}
pub fn cache_path(data: &Path, roots: &[PathBuf], exclusions: &[PathBuf]) -> PathBuf {
    let mut hash = 14695981039346656037u64;
    for group in [roots, exclusions] {
        for p in group {
            for b in path_key(p).as_bytes() {
                hash = (hash ^ (*b as u64)).wrapping_mul(1099511628211);
            }
            hash = (hash ^ 0xff).wrapping_mul(1099511628211);
        }
        hash = (hash ^ 0xfe).wrapping_mul(1099511628211);
    }
    data.join(format!("index-v5-{hash:016x}.bin"))
}
pub fn engine(
    roots: Vec<PathBuf>,
    tx: Sender<Work>,
    rx: Receiver<Work>,
    ev: Sender<Event>,
    data: PathBuf,
) {
    engine_managed(roots, tx, rx, ev, data, Control::default());
}
pub fn engine_controlled(
    roots: Vec<PathBuf>,
    tx: Sender<Work>,
    rx: Receiver<Work>,
    ev: Sender<Event>,
    data: PathBuf,
    latest: Arc<AtomicU64>,
) {
    engine_managed(
        roots,
        tx,
        rx,
        ev,
        data,
        Control {
            latest,
            ..Default::default()
        },
    );
}
pub fn engine_managed(
    roots: Vec<PathBuf>,
    tx: Sender<Work>,
    rx: Receiver<Work>,
    ev: Sender<Event>,
    data: PathBuf,
    control: Control,
) {
    let exclusions = crate::settings::exclusions(&data);
    let shared = Arc::new(Mutex::new(Pending::default()));
    let watch_shared = shared.clone();
    let ignored = data.clone();
    let mut watcher = notify::recommended_watcher(move |result: notify::Result<notify::Event>| {
        let mut pending = watch_shared.lock().unwrap_or_else(|e| e.into_inner());
        match result {
            Ok(event) if !matches!(event.kind, notify::EventKind::Access(_)) => {
                pending.add(
                    event
                        .paths
                        .into_iter()
                        .filter(|p| !path_excluded(p, std::slice::from_ref(&ignored)))
                        .collect(),
                );
            }
            Err(_) => pending.overflow = true,
            _ => {}
        }
    })
    .ok();
    let mut status = IndexStatus {
        scanning: true,
        ..Default::default()
    };
    for root in &roots {
        let result = match watcher.as_mut() {
            Some(w) => w
                .watch(root, RecursiveMode::Recursive)
                .map_err(|e| e.to_string()),
            None => Err("文件监听器初始化失败".into()),
        };
        if let Err(e) = result {
            status
                .watcher_failures
                .push(format!("{}：{e}", root.display()));
        }
    }
    let cache = cache_path(&data, &roots, &exclusions);
    let mut rows = if cache.exists() {
        load_cache(&cache, &roots)
    } else {
        load_cache(&data.join("index-v3.bin"), &roots)
    };
    rows.retain(|e| !path_excluded(Path::new(&e.path), &exclusions));
    let mut complete_base = cache.exists() || !rows.is_empty();
    status.indexed = rows.len();
    status.last_checked = fs::read_to_string(cache.with_extension("checked"))
        .ok()
        .and_then(|s| s.parse().ok());
    let mut query_now = (String::new(), 0, 0, 0, 0);
    let mut previous: Option<(String, usize, u64, usize, Vec<usize>)> = None;
    let scanned_progress = Arc::new(AtomicUsize::new(0));
    let mut generation = 1;
    let mut scanner = Some(start_scan(
        roots.clone(),
        exclusions.clone(),
        tx.clone(),
        ev.clone(),
        control.stop.clone(),
        generation,
        scanned_progress.clone(),
    ));
    let mut next_scan = Instant::now() + control.timing.reconcile;
    let mut scan_again = false;
    let mut delta = HashSet::new();
    let mut dirty_since: Option<Instant> = None;
    let mut changed_at = Instant::now();
    let mut cache_attempt = Instant::now();
    let mut last_status = Instant::now();
    let mut repaint = true;
    let mut graceful = false;
    let _ = ev.send(Event::Status(status.clone()));
    loop {
        if control.stop.load(Ordering::Relaxed) {
            break;
        }
        let now = Instant::now();
        status.scanned = scanned_progress.load(Ordering::Relaxed);
        if scanner.is_none() && (scan_again || now >= next_scan) {
            generation += 1;
            scan_again = false;
            status.scanning = true;
            scanned_progress.store(0, Ordering::Relaxed);
            scanner = Some(start_scan(
                roots.clone(),
                exclusions.clone(),
                tx.clone(),
                ev.clone(),
                control.stop.clone(),
                generation,
                scanned_progress.clone(),
            ));
            let _ = ev.send(Event::Status(status.clone()));
        }
        let ready_batch = {
            let mut p = shared.lock().unwrap_or_else(|e| e.into_inner());
            if p.overflow {
                scan_again = true;
                p.overflow = false;
            }
            if p.first
                .is_some_and(|t| now.duration_since(t) >= control.timing.batch)
            {
                p.first = None;
                Some(p.paths.drain().collect::<Vec<_>>())
            } else {
                None
            }
        };
        if let Some(paths) = ready_batch {
            if scanner.is_some() {
                delta.extend(paths.iter().cloned());
                if delta.len() > 20_000 {
                    delta.clear();
                    scan_again = true;
                }
            }
            apply_changes(&mut rows, paths, &exclusions, &control.stop);
            previous = None;
            dirty_since.get_or_insert(now);
            changed_at = now;
            repaint = true;
            status.indexed = rows.len();
        }
        if complete_base
            && scanner.is_none()
            && dirty_since.is_some_and(|t| {
                now.duration_since(changed_at) >= control.timing.cache_idle
                    || now.duration_since(t) >= control.timing.cache_max
            })
            && now.duration_since(cache_attempt) >= control.timing.cache_idle
        {
            cache_attempt = now;
            match save_cache(&cache, &roots, &rows, status.last_checked, &control.stop) {
                Ok(()) => {
                    dirty_since = None;
                    status.cache_error = None;
                }
                Err(e) => status.cache_error = Some(e.to_string()),
            };
            let _ = ev.send(Event::Status(status.clone()));
        }
        if now.duration_since(last_status) >= Duration::from_secs(1) {
            last_status = now;
            let _ = ev.send(Event::Status(status.clone()));
        }
        if repaint {
            repaint = false;
            let start = Instant::now();
            let (q, k, d, sort, id) = &query_now;
            let normalized = crate::input::normalize_search_text(q).to_lowercase();
            let narrowed = previous.as_ref().filter(|(old, pk, pd, ps, _)| {
                *pk == *k
                    && *pd == 0
                    && *d == 0
                    && *ps == *sort
                    && simple_literal(old)
                    && simple_literal(&normalized)
                    && normalized.starts_with(old)
            });
            let cancel = || {
                control.stop.load(Ordering::Relaxed)
                    || control.latest.load(Ordering::Relaxed) != *id
            };
            let result = search(
                &rows,
                q,
                *k,
                *d,
                *sort,
                narrowed.map(|x| x.4.as_slice()),
                cancel,
            );
            if !cancel() {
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
                let mut hint =
                    diagnostics::explain(q, &entries, &roots, &exclusions, status.scanning, *k, *d);
                if total == 0
                    && (*k != 0 || *d != 0)
                    && direct_path(q).is_none()
                    && error.is_empty()
                {
                    if let Ok(unfiltered) = search(&rows, q, 0, 0, *sort, None, cancel) {
                        if unfiltered.total > 0 {
                            hint.message = format!(
                                "当前类型或时间筛选隐藏了 {} 项匹配，点击“清除筛选”查看。",
                                unfiltered.total
                            );
                            hint.clear_filters = true;
                        }
                    }
                }
                if !cancel() {
                    let _ = ev.send(Event::Hint(*id, hint));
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
        }
        let work = match rx.recv_timeout(Duration::from_millis(50)) {
            Ok(w) => w,
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(_) => break,
        };
        match work {
            Work::Stop => {
                graceful = true;
                break;
            }
            Work::Query(q, k, d) => {
                query_now = (q, k, d, 0, control.latest.load(Ordering::Relaxed));
                repaint = true;
            }
            Work::QueryV2(q, k, d, s, id) => {
                query_now = (q, k, d, s, id);
                repaint = true;
            }
            Work::Changes(paths) => shared.lock().unwrap_or_else(|e| e.into_inner()).add(paths),
            Work::Refresh => scan_again = true,
            Work::Scanned(id, report) => {
                if id != generation || report.cancelled {
                    continue;
                }
                if let Some(h) = scanner.take() {
                    let _ = h.join();
                }
                rows = report.rows;
                let mut pending = shared.lock().unwrap_or_else(|e| e.into_inner());
                delta.extend(pending.paths.drain());
                pending.first = None;
                drop(pending);
                apply_changes(
                    &mut rows,
                    delta.drain().collect(),
                    &exclusions,
                    &control.stop,
                );
                if control.stop.load(Ordering::Relaxed) {
                    break;
                }
                complete_base = true;
                previous = None;
                status.scanning = false;
                scanned_progress.store(rows.len(), Ordering::Relaxed);
                status.scanned = rows.len();
                status.indexed = rows.len();
                status.skipped = report.skipped;
                status.issues = report.issues;
                status.last_checked = Some(epoch());
                status.scans_completed += 1;
                let now = Instant::now();
                next_scan = now + control.timing.reconcile;
                dirty_since.get_or_insert(now);
                changed_at = now;
                let _ = ev.send(Event::Ready(rows.len(), status.skipped));
                let _ = ev.send(Event::Status(status.clone()));
                repaint = true;
            }
        }
    }
    let external_cancel = control.stop.swap(true, Ordering::Relaxed);
    drop(watcher);
    if let Some(h) = scanner {
        let _ = h.join();
    }
    if graceful && !external_cancel && complete_base {
        let paths = shared
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .paths
            .drain()
            .collect();
        let stop = AtomicBool::new(false);
        apply_changes(&mut rows, paths, &exclusions, &stop);
        let _ = save_cache(&cache, &roots, &rows, status.last_checked, &stop);
    }
}
fn apply_changes(
    rows: &mut Vec<Entry>,
    paths: Vec<PathBuf>,
    exclusions: &[PathBuf],
    stop: &AtomicBool,
) {
    let mut paths: Vec<_> = paths
        .into_iter()
        .filter(|p| !excluded(p) && !path_excluded(p, exclusions))
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    paths.sort_by_key(|p| p.components().count());
    let mut keys = HashSet::new();
    let mut minimal = vec![];
    for p in paths {
        if keys.contains(&path_key(&p))
            || p.ancestors().skip(1).any(|a| keys.contains(&path_key(a)))
        {
            continue;
        }
        keys.insert(path_key(&p));
        minimal.push(p);
    }
    rows.retain(|e| {
        !keys.contains(&e.lower)
            && !e
                .lower
                .match_indices('\\')
                .any(|(i, _)| keys.contains(&e.lower[..i]))
    });
    for p in minimal {
        if stop.load(Ordering::Relaxed) {
            return;
        }
        use std::os::windows::fs::MetadataExt;
        if fs::symlink_metadata(&p).is_ok_and(|m| m.file_attributes() & 0x400 != 0) {
            continue;
        }
        if let Some(e) = Entry::read(&p) {
            let dir = e.dir;
            rows.push(e);
            if dir {
                rows.extend(scan_detailed(&[p], exclusions, stop, |_| {}).rows);
            }
        }
    }
}
pub fn save_cache(
    path: &Path,
    roots: &[PathBuf],
    rows: &[Entry],
    last_checked: Option<u64>,
    stop: &AtomicBool,
) -> std::io::Result<()> {
    if stop.load(Ordering::Relaxed) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::Interrupted,
            "旧索引已取消",
        ));
    }
    let data = bincode::serialize(&(roots, rows)).map_err(std::io::Error::other)?;
    if let Some(p) = path.parent() {
        fs::create_dir_all(p)?;
    }
    let temp = path.with_extension("tmp");
    let mut f = fs::File::create(&temp)?;
    f.write_all(&data)?;
    f.sync_all()?;
    drop(f);
    if stop.load(Ordering::Relaxed) {
        let _ = fs::remove_file(temp);
        return Err(std::io::Error::new(
            std::io::ErrorKind::Interrupted,
            "旧索引已取消",
        ));
    }
    crate::hotkey::atomic_move(&temp, path)?;
    if let Some(t) = last_checked {
        fs::write(path.with_extension("checked"), t.to_string())?;
    }
    Ok(())
}
pub fn load_cache(path: &Path, roots: &[PathBuf]) -> Vec<Entry> {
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
        .map(|(_, mut r)| {
            for e in &mut r {
                e.lower = path_key(Path::new(&e.path));
            }
            r
        })
        .unwrap_or_default()
}
