use crate::error::Result;
use std::fs::{self, File, OpenOptions};
use std::path::{Path, PathBuf};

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
