use crate::core::romanize;
pub fn segments(name: &str, query: &str) -> Vec<(String, bool)> {
    let mut flags = vec![false; name.chars().count()];
    let chars: Vec<char> = name.chars().collect();
    let normalized = crate::input::normalize_search_text(query);
    let terms: Vec<String> = normalized
        .split(|c: char| c.is_whitespace() || c == '|' || c == '"')
        .filter(|w| !w.starts_with('!') && !w.contains(':'))
        .flat_map(|w| w.split(['*', '?']))
        .filter(|w| !w.is_empty())
        .map(|w| w.to_lowercase())
        .collect();
    for term in terms {
        for i in 0..chars.len() {
            let mut s = String::new();
            for j in i..chars.len() {
                s.extend(chars[j].to_lowercase());
                if s == term {
                    flags[i..=j].fill(true);
                    break;
                }
                if s.len() > term.len() {
                    break;
                }
            }
        }
        let (full, short) = romanize(name);
        if term.is_ascii()
            && term.len() >= 2
            && (!full.is_empty() && (full.contains(&term) || short.contains(&term)))
            && !name.to_lowercase().contains(&term)
        {
            let stem = name.rsplit_once('.').map_or(name, |(s, _)| s);
            let n = stem.chars().count();
            flags[..n].fill(true);
        }
    }
    let mut result: Vec<(String, bool)> = vec![];
    for (c, hit) in chars.into_iter().zip(flags) {
        if let Some((s, h)) = result.last_mut() {
            if *h == hit {
                s.push(c);
                continue;
            }
        }
        result.push((c.to_string(), hit));
    }
    result
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unicode_and_pinyin() {
        let r = segments("📄方案.md", "方案");
        assert_eq!(
            r.iter().map(|x| x.0.as_str()).collect::<String>(),
            "📄方案.md"
        );
        assert!(r.contains(&("方案".into(), true)));
        assert!(segments("方案.md", "fa")
            .iter()
            .any(|(s, h)| *h && s == "方案"));
        assert!(segments("方案.md", "!方案").iter().all(|x| !x.1));
    }
}
