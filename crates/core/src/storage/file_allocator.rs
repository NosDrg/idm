use crate::error::Result;
use std::fs::{self, File, OpenOptions};
use std::path::Path;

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
        file.set_len(size_bytes)?;
    }
    Ok(file)
}
