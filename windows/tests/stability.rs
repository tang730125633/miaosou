use std::{
    fs,
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};
use zel_find::core::*;
struct Temp(PathBuf);
impl Temp {
    fn new(label: &str) -> Self {
        let p = std::env::temp_dir().join(format!(
            "zel-stability-{label}-{}",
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
#[test]
fn windows_path_spellings_have_same_scope() {
    let root = PathBuf::from(r"C:\Project");
    for p in [
        r"C:\Project\方案.md",
        r"c:/project/方案.md",
        r"\\?\C:\Project\方案.md",
    ] {
        assert!(
            path_excluded(&PathBuf::from(p), std::slice::from_ref(&root)),
            "{p}"
        );
    }
    assert_eq!(
        path_key(&PathBuf::from(r"\\?\UNC\server\share\方案.md")),
        path_key(&PathBuf::from(r"\\server\share\方案.md"))
    );
    assert!(!path_excluded(&PathBuf::from(r"C:\Projects\a"), &[root]));
}
#[test]
fn real_long_unicode_path_can_scan_and_query() {
    let t = Temp::new("long");
    let mut folder = t.0.clone();
    for i in 0..18 {
        folder = folder.join(format!("第{i}层-中文资料与空间布局方案"));
    }
    fs::create_dir_all(&folder).unwrap();
    let file = folder.join("方案（最终）.md");
    fs::write(&file, "long path fixture").unwrap();
    assert!(file.as_os_str().to_string_lossy().encode_utf16().count() > 260);
    let (rows, skipped) = scan(std::slice::from_ref(&t.0), |_| {});
    assert_eq!(skipped, 0);
    assert!(query(&rows, "方案", 0, 0)
        .unwrap()
        .0
        .iter()
        .any(|e| e.path == file.to_string_lossy()));
    assert_eq!(query(&[], &file.to_string_lossy(), 0, 0).unwrap().1, 1);
    let extended = format!(r"\\?\{}", file.display());
    assert_eq!(query(&[], &extended, 0, 0).unwrap().1, 1);
    assert!(path_excluded(
        &PathBuf::from(extended),
        std::slice::from_ref(&t.0)
    ));
    assert_eq!(fs::read_to_string(file).unwrap(), "long path fixture");
}
#[test]
fn input_normalization_is_idempotent_and_caret_is_bounded() {
    for text in [
        "《方案》。md",
        "📄【方案】…",
        "方案，图纸；最新版",
        r"“C:\Users\测试（用户）\方案。md”",
        "ｅｘｔ：ｐｄｆ；ｍｄ",
    ] {
        let n = zel_find::input::normalize_search_text(text);
        assert_eq!(zel_find::input::normalize_search_text(&n), n);
        let units = text.encode_utf16().count() as u32;
        for caret in 0..=units {
            let (out, a, b) = zel_find::input::normalize_selection(text, caret, caret);
            assert_eq!(a, b);
            assert!(a <= out.encode_utf16().count() as u32);
        }
    }
}
