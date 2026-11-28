use crate::error::Result;
use crate::storage::file_allocator::preallocate_file;
use std::fs::File;
use std::os::windows::fs::FileExt;
use std::path::Path;
use std::sync::Arc;

pub const WORKER_WRITE_BUFFER_SIZE: usize = 512 * 1024;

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

    pub fn write_at_offset(&self, offset: u64, data: &[u8]) -> Result<()> {
        write_all_positioned(&self.file, offset, data)
    }

    pub async fn write_at_offset_async(&self, offset: u64, data: Vec<u8>) -> Result<()> {
        if data.is_empty() {
            return Ok(());
        }
        let file = Arc::clone(&self.file);
        tokio::task::spawn_blocking(move || write_all_positioned(&file, offset, &data))
            .await
            .map_err( std::io::Error::other)??;
        Ok(())
    }

    pub async fn flush_async(&self) -> Result<()> {
        let file = Arc::clone(&self.file);
        tokio::task::spawn_blocking(move || file.sync_data())
            .await
            .map_err(std::io::Error::other)??;
        Ok(())
    }

    pub fn flush(&self) -> Result<()> {
        self.file.sync_data()?;
        Ok(())
    }
}

fn write_all_positioned(file: &File, mut offset: u64, mut data: &[u8]) -> Result<()> {
    while !data.is_empty() {
        let written = file.seek_write(data, offset)?;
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

pub struct WorkerWriteBuffer {
    writer: Arc<ChunkWriter>,
    buf: Vec<u8>,
    base_offset: u64,
}

impl WorkerWriteBuffer {
    pub fn new(writer: Arc<ChunkWriter>, start_offset: u64) -> Self {
        Self {
            writer,
            buf: Vec::with_capacity(WORKER_WRITE_BUFFER_SIZE),
            base_offset: start_offset,
        }
    }

    pub fn reset(&mut self, start_offset: u64) {
        self.buf.clear();
        self.base_offset = start_offset;
    }

    pub async fn push(&mut self, mut slice: &[u8]) -> Result<u64> {
        let mut flushed_bytes = 0u64;
        while !slice.is_empty() {
            let space = WORKER_WRITE_BUFFER_SIZE.saturating_sub(self.buf.len());
            let take = slice.len().min(space);
            self.buf.extend_from_slice(&slice[..take]);
            slice = &slice[take..];
            if self.buf.len() >= WORKER_WRITE_BUFFER_SIZE {
                flushed_bytes += self.flush().await?;
            }
        }
        Ok(flushed_bytes)
    }

    pub async fn flush(&mut self) -> Result<u64> {
        if self.buf.is_empty() {
            return Ok(0);
        }
        let len = self.buf.len() as u64;
        let offset = self.base_offset;
        let mut payload = Vec::with_capacity(WORKER_WRITE_BUFFER_SIZE);
        std::mem::swap(&mut self.buf, &mut payload);
        self.base_offset = self.base_offset.saturating_add(len);
        self.writer.write_at_offset_async(offset, payload).await?;
        Ok(len)
    }
}

impl Drop for WorkerWriteBuffer {
    fn drop(&mut self) {
        if !self.buf.is_empty() {
            let _ = write_all_positioned(&self.writer.file, self.base_offset, &self.buf);
            self.buf.clear();
        }
    }
}
