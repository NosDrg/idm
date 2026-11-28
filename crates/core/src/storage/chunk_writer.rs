use crate::error::Result;
use crate::storage::file_allocator::preallocate_file;
use std::fs::File;
use std::os::windows::fs::FileExt;
use std::path::Path;
use std::sync::Arc;

pub struct ChunkWriter {
    pub file: Arc<File>,
}

impl ChunkWriter {
    pub fn open(path: &Path, preallocate_size: Option<u64>) -> Result<Self> {
        let file = preallocate_file(path, preallocate_size.unwrap_or(0))?;
        Ok(Self {
            file: Arc::new(file),
        })
    }

    pub fn write_at_offset(&self, mut offset: u64, mut data: &[u8]) -> Result<()> {
        while !data.is_empty() {
            let written = self.file.seek_write(data, offset)?;
            if written == 0 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::WriteZero,
                    "seek_write returned 0 bytes",
                )
                .into());
            }
            offset += written as u64;
            data = &data[written..];
        }
        Ok(())
    }

    pub fn flush(&self) -> Result<()> {
        self.file.sync_data()?;
        Ok(())
    }
}
