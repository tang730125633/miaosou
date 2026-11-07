use std::{
    fs,
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};
use zel_find::{
    core::*,
    preview::{self, Preview},
    settings,
};
fn entry(name: &str, time: u64) -> Entry {
    let path = format!("D:\\项目\\{name}");
    let (roman, initials) = romanize(name);
    Entry {
        lower: path.to_lowercase(),
        path,
        name: name.into(),
        modified: time,
        dir: false,
        roman,
        initials,
    }
}
#[test]
fn pinyin_and_sorting() {
    let rows = vec![
        entry("方案.md", 1),
        entry("报告方案.md", 99),
        entry("测试.txt", 100),
    ];
    for q in ["fa", "fangan", "bgfa"] {
        assert!(query(&rows, q, 0, 0).unwrap().1 >= 1, "{q}");
    }
    let r = search(&rows, "方案", 0, 0, 0, None, || false).unwrap();
    assert_eq!(r.entries[0].name, "方案.md");
    let r = search(&rows, "方案", 0, 0, 1, None, || false).unwrap();
    assert_eq!(r.entries[0].name, "报告方案.md");
}
#[test]
fn narrowing_keeps_all_candidates_and_cancel() {
    let rows: Vec<_> = (0..1200)
        .map(|i| entry(&format!("file{i}.txt"), i))
        .collect();
    let r = search(&rows, "file", 0, 0, 0, None, || false).unwrap();
    assert_eq!(r.candidates.len(), 1200);
    let small = search(&rows, "file12", 0, 0, 0, Some(&r.candidates), || false).unwrap();
    let full = search(&rows, "file12", 0, 0, 0, None, || false).unwrap();
    assert_eq!(small.total, full.total);
    assert_eq!(
        small.entries.iter().map(|e| &e.path).collect::<Vec<_>>(),
        full.entries.iter().map(|e| &e.path).collect::<Vec<_>>()
    );
    assert!(search(&rows, "file", 0, 0, 0, None, || true).is_err());
    assert!(!simple_literal("file !old"));
    assert!(!simple_literal("ext:txt"));
}
fn temp(label: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!(
        "zel-v3-{label}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&p).unwrap();
    p
}
#[test]
fn exclusions_and_settings() {
    let p = temp("exclude");
    let blocked = p.join("blocked");
    let sibling = p.join("blocked-more");
    fs::create_dir(&blocked).unwrap();
    fs::create_dir(&sibling).unwrap();
    fs::write(blocked.join("skip.txt"), "x").unwrap();
    fs::write(sibling.join("keep.txt"), "x").unwrap();
    settings::save_paths(
        &p.join("excluded-folders.txt"),
        std::slice::from_ref(&blocked),
    )
    .unwrap();
    let exclusions = settings::exclusions(&p);
    let (rows, _) = scan_with_exclusions(std::slice::from_ref(&p), &exclusions, |_| {});
    assert!(!rows.iter().any(|e| e.name == "skip.txt"));
    assert!(rows.iter().any(|e| e.name == "keep.txt"));
    assert!(Entry::read(&blocked.join("skip.txt")).is_some());
    fs::remove_dir_all(p).unwrap();
}
#[test]
fn previews_are_bounded_and_readonly() {
    let p = temp("preview");
    let text = p.join("方案.md");
    fs::write(&text, "# 标题\n内容").unwrap();
    let before = fs::read(&text).unwrap();
    if let Preview::Text(t) = preview::load(&text).unwrap() {
        assert!(t.contains("标题"));
    } else {
        panic!("expected text")
    };
    assert_eq!(fs::read(&text).unwrap(), before);
    let large = p.join("large.log");
    fs::write(&large, vec![b'a'; 300 * 1024]).unwrap();
    if let Preview::Text(t) = preview::load(&large).unwrap() {
        assert!(t.contains("前 256KB"));
        assert!(t.len() < 270 * 1024);
    } else {
        panic!()
    };
    let image = p.join("test.png");
    image::RgbaImage::from_pixel(2, 3, image::Rgba([255, 0, 0, 255]))
        .save(&image)
        .unwrap();
    if let Preview::Image {
        width,
        height,
        bgra,
    } = preview::load(&image).unwrap()
    {
        assert_eq!((width, height), (2, 3));
        assert_eq!(&bgra[..4], &[0, 0, 255, 255]);
    } else {
        panic!()
    };
    let pdf = p.join("demo.pdf");
    fs::write(&pdf, "not decoded").unwrap();
    if let Preview::Text(t) = preview::load(&pdf).unwrap() {
        assert!(t.contains("仅显示文件信息"));
    }
    fs::remove_dir_all(p).unwrap();
}
#[test]
fn shell_drag_exports_file_without_dragging() {
    use windows::Win32::System::{
        Com::{DVASPECT_CONTENT, FORMATETC, TYMED_HGLOBAL},
        Ole::{OleInitialize, OleUninitialize},
    };
    let p = temp("drag");
    let file = p.join("拖放测试.txt");
    fs::write(&file, "no change").unwrap();
    unsafe {
        OleInitialize(None).unwrap();
        {
            let data = zel_find::platform::data_object(&file.to_string_lossy()).unwrap();
            let format = FORMATETC {
                cfFormat: 15,
                ptd: std::ptr::null_mut(),
                dwAspect: DVASPECT_CONTENT.0,
                lindex: -1,
                tymed: TYMED_HGLOBAL.0 as u32,
            };
            assert!(data.QueryGetData(&format).is_ok());
        }
        OleUninitialize();
    }
    assert_eq!(fs::read_to_string(file).unwrap(), "no change");
    fs::remove_dir_all(p).unwrap();
}
#[test]
fn startup_quotes_spaces() {
    assert_eq!(
        zel_find::platform::startup_command(&PathBuf::from(r"C:\My Apps\ZelFind.exe")),
        r#""C:\My Apps\ZelFind.exe" --background"#
    );
}
#[test]
fn scope_save_rolls_back_if_second_file_fails() {
    let p = temp("scope-transaction");
    let original = vec![p.join("old")];
    settings::save_paths(&p.join("folders.txt"), &original).unwrap();
    std::fs::create_dir(p.join("excluded-folders.txt")).unwrap();
    assert!(settings::save_scope(&p, &[p.join("new")], &[]).is_err());
    assert_eq!(
        std::fs::read_to_string(p.join("folders.txt")).unwrap(),
        original[0].to_string_lossy()
    );
    assert!(settings::save_scope(&p, &[], &[]).is_err());
    std::fs::remove_dir_all(p).unwrap();
}
