use crate::core::*;
use std::path::{Path, PathBuf};
#[derive(Clone, Debug, Default)]
pub struct SearchHint {
    pub message: String,
    pub add_folder: Option<PathBuf>,
    pub clear_filters: bool,
}
pub fn explain(
    query: &str,
    rows: &[Entry],
    roots: &[PathBuf],
    exclusions: &[PathBuf],
    scanning: bool,
    kind: usize,
    days: u64,
) -> SearchHint {
    if let Some(path) = direct_path(query) {
        match std::fs::metadata(&path) {
            Ok(meta) => {
                let in_scope = path_excluded(&path, roots);
                let in_appdata = path.components().any(|c| {
                    c.as_os_str()
                        .to_string_lossy()
                        .eq_ignore_ascii_case("AppData")
                });
                let explicit_appdata = roots.iter().any(|root| {
                    path_excluded(&path, std::slice::from_ref(root))
                        && root.components().any(|c| {
                            c.as_os_str()
                                .to_string_lossy()
                                .eq_ignore_ascii_case("AppData")
                        })
                });
                if path_excluded(&path, exclusions)
                    || excluded(&path)
                    || (in_scope && in_appdata && !explicit_appdata)
                {
                    return SearchHint {
                        message:
                            "已按完整路径找到；该位置被排除，不参与普通搜索。可在“设置范围”查看。"
                                .into(),
                        ..Default::default()
                    };
                }

                if !in_scope {
                    return SearchHint {
                        message: "已按完整路径找到；该目录尚未加入搜索范围，关键词搜索不会覆盖它。"
                            .into(),
                        add_folder: if meta.is_dir() {
                            Some(path)
                        } else {
                            path.parent().map(Path::to_path_buf)
                        },
                        clear_filters: false,
                    };
                }
                return SearchHint {
                    message: if scanning {
                        "已按完整路径找到；索引仍在核对，完整路径不受筛选限制。"
                    } else {
                        "已按完整路径找到；不受类型或时间筛选限制。"
                    }
                    .into(),
                    ..Default::default()
                };
            }
            Err(e) => {
                return SearchHint {
                    message: if e.kind() == std::io::ErrorKind::NotFound {
                        "这个完整路径当前不存在，可能已移动、删除或磁盘未连接。".into()
                    } else {
                        format!("无法读取这个路径：{e}")
                    },
                    ..Default::default()
                }
            }
        }
    }
    if !rows.is_empty() {
        return SearchHint::default();
    }
    SearchHint {
        message: if scanning {
            "正在建立或核对索引，当前结果可能不完整；可以粘贴完整路径直接查找。"
        } else if kind != 0 || days != 0 {
            "当前筛选下没有匹配项；可清除筛选，或检查搜索范围。"
        } else {
            "当前搜索范围没有匹配项；可查看范围或重新核对，不能据此判断其他磁盘上是否存在。"
        }
        .into(),
        clear_filters: kind != 0 || days != 0,
        add_folder: None,
    }
}
