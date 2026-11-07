use serde::{Deserialize, Serialize};
use std::{
    cmp::Reverse,
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};

#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct Entry {
    pub path: String,
    pub name: String,
    pub modified: u64,
    pub dir: bool,
    pub lower: String,
    pub roman: String,
    pub initials: String,
}
impl Entry {
    pub fn read(p: &Path) -> Option<Self> {
        let m = fs::metadata(p).ok()?;
        let path = p.to_string_lossy().into_owned();
        let name = p
            .file_name()
            .unwrap_or(p.as_os_str())
            .to_string_lossy()
            .into_owned();
        let modified = m
            .modified()
            .ok()?
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let (roman, initials) = romanize(&name);
        Some(Self {
            roman,
            initials,
            lower: path_key(Path::new(&path)),
            path,
            name,
            modified,
            dir: m.is_dir(),
        })
    }
}
pub fn direct_path(input: &str) -> Option<PathBuf> {
    parse_literal_path(&crate::input::normalize_search_text(input))
}
pub(crate) fn parse_literal_path(input: &str) -> Option<PathBuf> {
    let mut s = input.trim().trim_matches(['"', '\'']).to_string();
    if s.to_lowercase().starts_with("file://") {
        s = s[7..].to_string();
        let mut bytes = Vec::new();
        let b = s.as_bytes();
        let mut i = 0;
        while i < b.len() {
            if b[i] == b'%' && i + 2 < b.len() {
                let hex = std::str::from_utf8(&b[i + 1..i + 3]).ok()?;
                bytes.push(u8::from_str_radix(hex, 16).ok()?);
                i += 3;
            } else {
                bytes.push(b[i]);
                i += 1;
            }
        }
        s = String::from_utf8(bytes).ok()?;
        if !s.starts_with('/') && !s.as_bytes().get(1).is_some_and(|c| *c == b':') {
            s = format!("//{s}");
        }
    }
    if s.starts_with('/') && s.as_bytes().get(2) == Some(&b':') {
        s.remove(0);
    }
    let b = s.as_bytes();
    if (b.len() > 2
        && b[0].is_ascii_alphabetic()
        && b[1] == b':'
        && (b[2] == b'/' || b[2] == b'\\'))
        || s.starts_with("\\\\")
        || s.starts_with("//")
    {
        Some(PathBuf::from(s.replace('/', "\\")))
    } else {
        None
    }
}
fn wild(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut i, mut j, mut star, mut mark) = (0, 0, None, 0);
    while j < t.len() {
        if i < p.len() && (p[i] == '?' || p[i] == t[j]) {
            i += 1;
            j += 1;
        } else if i < p.len() && p[i] == '*' {
            star = Some(i);
            i += 1;
            mark = j;
        } else if let Some(s) = star {
            i = s + 1;
            mark += 1;
            j = mark;
        } else {
            return false;
        }
    }
    while i < p.len() && p[i] == '*' {
        i += 1;
    }
    i == p.len()
}
#[derive(Debug)]
pub struct SearchResult {
    pub entries: Vec<Entry>,
    pub total: usize,
    pub candidates: Vec<usize>,
}
pub fn romanize(name: &str) -> (String, String) {
    use pinyin::ToPinyin;
    if name.is_ascii() {
        return (String::new(), String::new());
    }
    let mut full = String::new();
    let mut short = String::new();
    for c in name.chars() {
        if let Some(p) = c.to_pinyin() {
            full.push_str(p.plain());
            if let Some(c) = p.plain().chars().next() {
                short.push(c);
            }
        } else {
            full.extend(c.to_lowercase());
            short.extend(c.to_lowercase());
        }
    }
    (full, short)
}
pub fn query(
    rows: &[Entry],
    text: &str,
    kind: usize,
    days: u64,
) -> Result<(Vec<Entry>, usize), String> {
    let r = search(rows, text, kind, days, 0, None, || false)?;
    Ok((r.entries, r.total))
}
pub fn simple_literal(q: &str) -> bool {
    !q.is_empty()
        && q.chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '-')
}
pub fn search(
    rows: &[Entry],
    text: &str,
    kind: usize,
    days: u64,
    sort: usize,
    candidates: Option<&[usize]>,
    cancel: impl Fn() -> bool,
) -> Result<SearchResult, String> {
    if let Some(path) = direct_path(text) {
        return Ok(match Entry::read(&path) {
            Some(e) => SearchResult {
                entries: vec![e],
                total: 1,
                candidates: vec![],
            },
            None => SearchResult {
                entries: vec![],
                total: 0,
                candidates: vec![],
            },
        });
    }
    let q = crate::input::normalize_search_text(text)
        .to_lowercase()
        .replace('/', "\\");
    let mut groups = vec![Vec::<String>::new()];
    let mut word = String::new();
    let mut quoted = false;
    for c in q.chars() {
        if c == '"' {
            quoted = !quoted;
        } else if !quoted && (c.is_whitespace() || c == '|') {
            if !word.is_empty() {
                groups.last_mut().unwrap().push(std::mem::take(&mut word));
            }
            if c == '|' {
                if groups.last().unwrap().is_empty() {
                    return Err("竖线两侧需要搜索词".into());
                }
                groups.push(vec![]);
            }
        } else {
            word.push(c);
        }
    }
    if quoted {
        return Err("请补齐路径两侧的引号".into());
    }
    if !word.is_empty() {
        groups.last_mut().unwrap().push(word);
    }
    if groups.len() > 1 && groups.last().unwrap().is_empty() {
        return Err("竖线后需要搜索词".into());
    }
    let now = std::time::SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let cutoff = if days == 0 {
        0
    } else {
        now.saturating_sub(days * 86400)
    };
    let mut hits = Vec::new();
    let mut matched_ids = Vec::new();
    let ids: Box<dyn Iterator<Item = usize> + '_> = match candidates {
        Some(ids) => Box::new(ids.iter().copied()),
        None => Box::new(0..rows.len()),
    };
    for (step, i) in ids.enumerate() {
        if step % 256 == 0 && cancel() {
            return Err("查询已取消".into());
        }
        let e = &rows[i];
        if e.modified < cutoff {
            continue;
        }
        let name_lower = e.lower.rsplit(['\\', '/']).next().unwrap_or(&e.lower);
        let ext = if e.dir {
            ""
        } else {
            name_lower
                .rsplit_once('.')
                .map(|(_, ext)| ext)
                .unwrap_or("")
        };
        let category = match kind {
            1 => e.dir,
            2 => ["dwg", "dxf"].contains(&ext),
            3 => [
                "pdf", "doc", "docx", "md", "txt", "xlsx", "xls", "pptx", "csv",
            ]
            .contains(&ext),
            4 => ["jpg", "jpeg", "png", "webp", "gif", "svg", "heic"].contains(&ext),
            5 => ["exe", "lnk", "appref-ms"].contains(&ext),
            _ => true,
        };
        if !category {
            continue;
        }
        let matched = groups.iter().any(|g| {
            g.iter().all(|t| {
                let (neg, w) = t
                    .strip_prefix('!')
                    .map(|x| (true, x))
                    .unwrap_or((false, t.as_str()));
                let m = if let Some(ex) = w.strip_prefix("ext:") {
                    ex.split(';').any(|s| s.trim_start_matches('.') == ext)
                } else if w.starts_with('.') {
                    w.split(',').any(|x| {
                        !x.is_empty()
                            && !ext.is_empty()
                            && ext.starts_with(x.trim_start_matches('.'))
                    })
                } else if w.contains(['*', '?']) {
                    wild(w, name_lower)
                } else {
                    e.lower.contains(w)
                        || (w.is_ascii()
                            && !w.is_empty()
                            && (e.roman.contains(w) || e.initials.contains(w)))
                };
                m != neg
            })
        });
        if matched {
            let name = name_lower;
            let rank = if q.is_empty() || name == q {
                0
            } else if name.starts_with(&q) {
                1
            } else if name.contains(&q) {
                2
            } else {
                3
            };
            matched_ids.push(i);
            hits.push((if sort == 1 { 0 } else { rank }, Reverse(e.modified), i));
        }
    }
    let total = hits.len();
    let compare = |a: &(i32, Reverse<u64>, usize), b: &(i32, Reverse<u64>, usize)| {
        if sort == 2 {
            rows[a.2].name.cmp(&rows[b.2].name).then(a.cmp(b))
        } else {
            a.cmp(b)
        }
    };
    if hits.len() > 300 {
        hits.select_nth_unstable_by(300, compare);
        hits.truncate(300);
    }
    hits.sort_unstable_by(compare);
    Ok(SearchResult {
        entries: hits.into_iter().map(|(_, _, i)| rows[i].clone()).collect(),
        total,
        candidates: matched_ids,
    })
}
pub fn excluded(p: &Path) -> bool {
    p.components().any(|c| {
        matches!(
            c.as_os_str().to_string_lossy().to_lowercase().as_str(),
            ".git" | "node_modules" | ".venv" | "$recycle.bin" | "system volume information"
        )
    })
}
pub fn scan(roots: &[PathBuf], progress: impl FnMut(usize)) -> (Vec<Entry>, usize) {
    scan_with_exclusions(roots, &[], progress)
}
/// Compare Windows paths independently of slash style and extended-length spelling.
pub fn path_key(path: &Path) -> String {
    let s = path.to_string_lossy().replace('/', "\\").to_lowercase();
    if let Some(rest) = s.strip_prefix(r"\\?\unc\") {
        format!(r"\\{rest}")
    } else if s.starts_with(r"\\?\")
        && s.as_bytes().get(4).is_some_and(u8::is_ascii_alphabetic)
        && s.as_bytes().get(5) == Some(&b':')
    {
        s[4..].to_string()
    } else {
        s
    }
}
pub fn path_excluded(path: &Path, roots: &[PathBuf]) -> bool {
    let p = path_key(path);
    roots.iter().any(|r| {
        let r = path_key(r).trim_end_matches('\\').to_string();
        p == r || p.starts_with(&(r + "\\"))
    })
}
#[derive(Debug, Default)]
pub struct ScanReport {
    pub rows: Vec<Entry>,
    pub skipped: usize,
    pub issues: Vec<String>,
    pub cancelled: bool,
}
pub fn scan_with_exclusions(
    roots: &[PathBuf],
    exclusions: &[PathBuf],
    progress: impl FnMut(usize),
) -> (Vec<Entry>, usize) {
    let r = scan_detailed(
        roots,
        exclusions,
        &std::sync::atomic::AtomicBool::new(false),
        progress,
    );
    (r.rows, r.skipped)
}
pub fn scan_detailed(
    roots: &[PathBuf],
    exclusions: &[PathBuf],
    stop: &std::sync::atomic::AtomicBool,
    mut progress: impl FnMut(usize),
) -> ScanReport {
    use std::sync::atomic::Ordering;
    let mut result = ScanReport::default();
    let mut seen = HashSet::new();
    let mut stack = roots.to_vec();
    fn issue(r: &mut ScanReport, p: &Path, why: String) {
        r.skipped += 1;
        if r.issues.len() < 100 {
            r.issues.push(format!("{}：{}", p.display(), why));
        }
    }
    while let Some(p) = stack.pop() {
        if stop.load(Ordering::Relaxed) {
            result.cancelled = true;
            return result;
        }
        if path_excluded(&p, exclusions) {
            continue;
        }
        if !seen.insert(path_key(&p)) {
            continue;
        }
        let entries = match fs::read_dir(&p) {
            Ok(x) => x,
            Err(e) => {
                issue(&mut result, &p, e.to_string());
                continue;
            }
        };
        for item in entries {
            if stop.load(Ordering::Relaxed) {
                result.cancelled = true;
                return result;
            }
            let item = match item {
                Ok(x) => x,
                Err(e) => {
                    issue(&mut result, &p, e.to_string());
                    continue;
                }
            };
            let path = item.path();
            if path_excluded(&path, exclusions)
                || excluded(&path)
                || item
                    .file_name()
                    .to_string_lossy()
                    .eq_ignore_ascii_case("AppData")
            {
                continue;
            }
            let m = match item.metadata() {
                Ok(m) => m,
                Err(e) => {
                    issue(&mut result, &path, e.to_string());
                    continue;
                }
            };
            use std::os::windows::fs::MetadataExt;
            if m.file_attributes() & 0x400 != 0 {
                issue(&mut result, &path, "目录链接或重解析点，按策略跳过".into());
                continue;
            }
            if m.is_dir() {
                stack.push(path.clone());
            }
            if let Some(e) = Entry::read(&path) {
                result.rows.push(e);
            } else {
                issue(
                    &mut result,
                    &path,
                    "文件在扫描中变化或无法读取元数据".into(),
                );
            }
            if result.rows.len() % 5000 == 0 {
                progress(result.rows.len());
            }
        }
    }
    result
}
pub fn config_dir() -> PathBuf {
    if let Some(p) = std::env::var_os("ZEL_FIND_DATA_DIR") {
        return PathBuf::from(p);
    }
    PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default()).join("ZelFind")
}
pub fn roots() -> Vec<PathBuf> {
    let own = config_dir().join("folders.txt");
    let legacy = PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default())
        .join("RecentFinder/folders.txt");
    let text = fs::read_to_string(own)
        .or_else(|_| fs::read_to_string(legacy))
        .unwrap_or_default();
    let mut r: Vec<PathBuf> = text
        .trim_start_matches('\u{feff}')
        .lines()
        .filter(|s| !s.trim().is_empty())
        .map(|s| PathBuf::from(s.trim()))
        .collect();
    if r.is_empty() {
        let h = PathBuf::from(std::env::var_os("USERPROFILE").unwrap_or_default());
        for n in ["Desktop", "Documents", "Downloads", "Pictures"] {
            r.push(h.join(n));
        }
    }
    r.sort();
    r.dedup();
    r
}
#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> Vec<Entry> {
        vec![
            Entry {
                path: r"D:\项目\方案.md".into(),
                lower: r"d:\项目\方案.md".into(),
                name: "方案.md".into(),
                modified: 1,
                dir: false,
                roman: String::new(),
                initials: String::new(),
            },
            Entry {
                path: r"D:\项目\旧图.dwg".into(),
                lower: r"d:\项目\旧图.dwg".into(),
                name: "旧图.dwg".into(),
                modified: 2,
                dir: false,
                roman: String::new(),
                initials: String::new(),
            },
        ]
    }
    #[test]
    fn paths() {
        for s in [
            r"/D:/项目/方案.md",
            r#""D:\项目\方案.md""#,
            r"file:///D:/%E9%A1%B9%E7%9B%AE/方案.md",
        ] {
            assert_eq!(direct_path(s).unwrap(), PathBuf::from(r"D:\项目\方案.md"));
        }
        assert!(direct_path("方案 .md").is_none());
        assert!(direct_path("/folder/test").is_none());
    }
    #[test]
    fn queries() {
        let r = fixture();
        assert_eq!(query(&r, "。md", 0, 0).unwrap().1, 1);
        assert_eq!(query(&r, "方案 | 旧图", 0, 0).unwrap().1, 2);
        assert_eq!(query(&r, "项目 !旧", 0, 0).unwrap().1, 1);
        assert_eq!(query(&r, "*.dwg", 0, 0).unwrap().1, 1);
        assert!(query(&r, "方案 |", 0, 0).is_err());
        assert_eq!(query(&r, "", 2, 0).unwrap().1, 1);
    }
    #[test]
    fn google_partial_path_and_keywords() {
        let path = r"C:\Program Files (x86)\Google\GoogleUpdater\updater.log.old";
        let rows = vec![Entry {
            path: path.into(),
            lower: path.to_lowercase(),
            name: "updater.log.old".into(),
            modified: 1,
            dir: false,
            roman: String::new(),
            initials: String::new(),
        }];
        for q in [
            r"Google\GoogleUpdater\updater.log.old",
            r"GoogleUpdater\updater.log.old",
            "Google/GoogleUpdater/updater.log.old",
            "Google Update .old",
            "updater.log.old",
            r#""Google\GoogleUpdater\updater.log.old""#,
        ] {
            assert_eq!(query(&rows, q, 0, 0).unwrap().1, 1, "query: {q}");
        }
        assert_eq!(query(&[], "Google Update .old", 0, 0).unwrap().1, 0);
    }
    #[test]
    fn wildcard_unicode() {
        assert!(wild("方?.*", "方案.md"));
        assert!(!wild("*.dwg", "方案.md"));
    }
}

#[cfg(test)]
mod filesystem_tests {
    use super::*;
    #[test]
    fn unindexed_path_and_scan_dedup() {
        let root = std::env::temp_dir().join(format!("zelfind-test-{}", std::process::id()));
        fs::create_dir_all(root.join("子目录")).unwrap();
        let file = root.join("子目录").join("方案。最终 版.md");
        fs::write(&file, "test").unwrap();
        let input = format!("/{}", file.to_string_lossy().replace('\\', "/"));
        assert_eq!(query(&[], &input, 2, 1).unwrap().1, 1);
        let (rows, _) = scan(&[root.clone(), root.join("子目录")], |_| {});
        assert_eq!(
            rows.iter()
                .filter(|e| e.path == file.to_string_lossy())
                .count(),
            1
        );
        assert!(rows.iter().any(|e| e.dir));
        let renamed = file.with_file_name("改名.md");
        fs::rename(&file, &renamed).unwrap();
        assert_eq!(query(&[], &input, 0, 0).unwrap().1, 0);
        assert_eq!(query(&[], &renamed.to_string_lossy(), 0, 0).unwrap().1, 1);
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn top_k_is_bounded_and_sorted() {
        let rows: Vec<_> = (0..1000)
            .map(|i| Entry {
                path: format!("D:\\x\\方案{i}.md"),
                name: format!("方案{i}.md"),
                lower: format!("d:\\x\\方案{i}.md"),
                modified: i,
                dir: false,
                roman: String::new(),
                initials: String::new(),
            })
            .collect();
        let (result, total) = query(&rows, "", 0, 0).unwrap();
        assert_eq!(total, 1000);
        assert_eq!(result.len(), 300);
        assert_eq!(result[0].modified, 999);
        assert_eq!(result[299].modified, 700);
    }
}
