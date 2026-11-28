use crate::error::Result;
use std::fs::{self, File, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

static AUTO_CATEGORIZE_ENABLED: AtomicBool = AtomicBool::new(false);

pub fn set_auto_categorize(enabled: bool) {
    AUTO_CATEGORIZE_ENABLED.store(enabled, Ordering::Relaxed);
}

pub fn is_auto_categorize_enabled() -> bool {
    AUTO_CATEGORIZE_ENABLED.load(Ordering::Relaxed)
}

pub fn category_subfolder_for_filename(filename: &str) -> &'static str {
    let ext = Path::new(filename)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    match ext.as_str() {
        "zip" | "rar" | "7z" | "tar" | "gz" => "Compressed",
        "exe" | "msi" | "msix" => "Programs",
        "pdf" | "docx" | "xlsx" | "pptx" | "txt" | "csv" => "Documents",
        "mp4" | "mkv" | "webm" | "mov" => "Video",
        "mp3" | "flac" | "wav" | "aac" => "Music",
        _ => "General",
    }
}

pub fn resolve_target_directory(base_dir: &Path, filename: &str) -> Result<PathBuf> {
    let dir = if is_auto_categorize_enabled() {
        base_dir.join(category_subfolder_for_filename(filename))
    } else {
        base_dir.to_path_buf()
    };
    if !dir.as_os_str().is_empty() {
        fs::create_dir_all(&dir)?;
    }
    Ok(dir)
}

pub fn part_file_path(target_path: &Path) -> PathBuf {
    let mut os = target_path.as_os_str().to_os_string();
    os.push(".idm.part");
    PathBuf::from(os)
}

pub fn preallocate_file(path: &Path, size_bytes: u64) -> Result<File> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)?;

    if size_bytes > 0 {
        let current_len = file.metadata().map(|m| m.len()).unwrap_or(0);
        if current_len != size_bytes {
            file.set_len(size_bytes)?;
        }
    }
    Ok(file)
}
