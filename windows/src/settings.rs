use std::{
    fs,
    path::{Path, PathBuf},
};
pub fn exclusions(data: &Path) -> Vec<PathBuf> {
    fs::read_to_string(data.join("excluded-folders.txt"))
        .unwrap_or_default()
        .trim_start_matches('\u{feff}')
        .lines()
        .filter(|s| !s.trim().is_empty())
        .map(|s| PathBuf::from(s.trim()))
        .collect()
}
pub fn save_paths(file: &Path, paths: &[PathBuf]) -> std::io::Result<()> {
    if let Some(p) = file.parent() {
        fs::create_dir_all(p)?;
    }
    let temp = file.with_extension("tmp");
    fs::write(
        &temp,
        paths
            .iter()
            .map(|p| p.to_string_lossy())
            .collect::<Vec<_>>()
            .join("\n"),
    )?;
    let a: Vec<u16> = temp
        .as_os_str()
        .to_string_lossy()
        .encode_utf16()
        .chain(Some(0))
        .collect();
    let b: Vec<u16> = file
        .as_os_str()
        .to_string_lossy()
        .encode_utf16()
        .chain(Some(0))
        .collect();
    if unsafe { windows_sys::Win32::Storage::FileSystem::MoveFileExW(a.as_ptr(), b.as_ptr(), 3) }
        == 0
    {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}
/// Save both scope lists. Restore the previous include-list if the second write fails.
pub fn save_scope(data: &Path, roots: &[PathBuf], excluded: &[PathBuf]) -> std::io::Result<()> {
    if roots.is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "at least one root is required",
        ));
    }
    let includes = data.join("folders.txt");
    let excludes = data.join("excluded-folders.txt");
    let previous = fs::read(&includes).ok();
    save_paths(&includes, roots)?;
    if let Err(error) = save_paths(&excludes, excluded) {
        let rollback = match previous {
            Some(bytes) => fs::write(&includes, bytes),
            None => fs::remove_file(&includes),
        };
        if let Err(rollback) = rollback {
            return Err(std::io::Error::other(format!(
                "{error}; restore failed: {rollback}"
            )));
        }
        return Err(error);
    }
    Ok(())
}
