//! Normalize search text only. Literal Windows paths retain their real spelling.
fn decoration(c: char) -> bool {
    matches!(
        c,
        '《' | '》'
            | '〈'
            | '〉'
            | '【'
            | '】'
            | '〔'
            | '〕'
            | '〖'
            | '〗'
            | '〘'
            | '〙'
            | '〚'
            | '〛'
            | '「'
            | '」'
            | '『'
            | '』'
            | '“'
            | '”'
            | '‘'
            | '’'
    )
}
pub fn normalize_search_text(input: &str) -> String {
    if crate::core::parse_literal_path(input).is_some() {
        return input.to_owned();
    }
    let unwrapped = input.trim().trim_matches(decoration);
    if crate::core::parse_literal_path(unwrapped).is_some() {
        return unwrapped.to_owned();
    }
    let mut out = String::with_capacity(input.len());
    for c in input.chars() {
        if decoration(c) {
            continue;
        }
        match c {
            '。' | '｡' | '﹒' | '·' => out.push('.'),
            '、' | '﹐' | '﹑' => out.push(','),
            '﹔' => out.push(';'),
            '﹕' => out.push(':'),
            '﹖' => out.push('?'),
            '﹗' => out.push('!'),
            '—' | '–' | '﹣' => out.push('-'),
            '…' => out.push_str("..."),
            '﹙' | '︵' => out.push('('),
            '﹚' | '︶' => out.push(')'),
            '﹛' | '︷' => out.push('{'),
            '﹜' | '︸' => out.push('}'),
            '﹝' => out.push('['),
            '﹞' => out.push(']'),
            '﹏' => out.push('_'),
            '\u{3000}' => out.push(' '),
            '\u{ff01}'..='\u{ff5e}' => out.push(char::from_u32(c as u32 - 0xfee0).unwrap()),
            _ => out.push(c),
        }
    }
    out
}
pub fn normalize_selection(text: &str, start: u32, end: u32) -> (String, u32, u32) {
    let normalized = normalize_search_text(text);
    if normalized == text {
        return (normalized, start, end);
    }
    fn prefix(text: &str, units: u32) -> &str {
        let mut count = 0;
        let mut end = 0;
        for (i, c) in text.char_indices() {
            if count + c.len_utf16() as u32 > units {
                break;
            }
            count += c.len_utf16() as u32;
            end = i + c.len_utf8();
        }
        &text[..end]
    }
    let len = normalized.encode_utf16().count() as u32;
    let a = (normalize_search_text(prefix(text, start))
        .encode_utf16()
        .count() as u32)
        .min(len);
    let b = (normalize_search_text(prefix(text, end))
        .encode_utf16()
        .count() as u32)
        .min(len);
    (normalized, a, b)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn punctuation_and_wrappers() {
        assert_eq!(normalize_search_text("。dwg，。dxf"), ".dwg,.dxf");
        assert_eq!(
            normalize_search_text("《方案》【终稿】「说明」『附件』"),
            "方案终稿说明附件"
        );
        assert_eq!(
            normalize_search_text("方案（最终）：更新；真的？！"),
            "方案(最终):更新;真的?!"
        );
        assert_eq!(
            normalize_search_text("ｆａｎｇａｎ　！旧｜报告"),
            "fangan !旧|报告"
        );
        assert_eq!(normalize_search_text("“方案”…—‘终稿’"), "方案...-终稿");
    }
    #[test]
    fn real_path_punctuation_is_preserved() {
        let path = r"C:\Users\Example（测试）\方案。最终.md";
        assert_eq!(normalize_search_text(path), path);
        assert_eq!(normalize_search_text(&format!("“{path}”")), path);
        assert_eq!(normalize_search_text(r"《C:\方案.md》"), r"C:\方案.md");
        assert_eq!(
            normalize_search_text(r"file:///C:/目录（最终）/图纸。md"),
            r"file:///C:/目录（最终）/图纸。md"
        );
    }
    #[test]
    fn caret_uses_utf16_units() {
        assert_eq!(normalize_selection("《方案》", 4, 4), ("方案".into(), 2, 2));
        assert_eq!(
            normalize_selection("📄《方案》", 6, 6),
            ("📄方案".into(), 4, 4)
        );
        assert_eq!(normalize_selection("方案…", 3, 3), ("方案...".into(), 5, 5));
    }
    #[test]
    fn ordinary_syntax_and_han_are_unchanged() {
        let q = "方案 !旧 *.md | ext:pdf;docx";
        assert_eq!(normalize_search_text(q), q);
        assert_eq!(normalize_search_text("零件〇一二三"), "零件〇一二三");
        for q in ["《方案》", "。md，。pdf", "“说明”", "方案（最终）"] {
            let n = normalize_search_text(q);
            assert_eq!(normalize_search_text(&n), n);
        }
    }
}
#[cfg(test)]
mod search_tests {
    use crate::core::*;
    fn entry() -> Entry {
        Entry {
            path: r"D:\Projects\方案.md".into(),
            name: "方案.md".into(),
            lower: r"d:\projects\方案.md".into(),
            modified: 0,
            dir: false,
            roman: "fangan.md".into(),
            initials: "fa.md".into(),
        }
    }
    #[test]
    fn wrapped_keywords_and_chinese_extension_list_find_files() {
        let rows = [entry()];
        for query_text in [
            "《方案》",
            "【方案】",
            "“方案”",
            "《方案》。md",
            "。dwg，。md",
            "ｅｘｔ：ｍｄ；ｐｄｆ",
        ] {
            assert_eq!(query(&rows, query_text, 0, 0).unwrap().1, 1, "{query_text}");
        }
    }
    #[test]
    fn ascii_search_operators_remain_intact() {
        let rows = [entry()];
        assert_eq!(query(&rows, "方案 ！旧", 0, 0).unwrap().1, 1);
        assert_eq!(query(&rows, "不存在 ｜ 《方案》", 0, 0).unwrap().1, 1);
        assert_eq!(query(&rows, "＊。ｍｄ", 0, 0).unwrap().1, 1);
    }
}
