use crate::engine::retry_policy::RetryPolicy;
use crate::engine::speed_limiter::SpeedLimiter;
use crate::error::{CoreError, Result};
use crate::protocol::http_client::HttpClient;
use crate::storage::chunk_writer::{ChunkWriter, WorkerWriteBuffer};
use futures_util::StreamExt;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

pub struct SegmentWorkerContext {
    pub segment_id: u8,
    pub url: String,
    pub headers: HashMap<String, String>,
    pub start_byte: u64,
    pub end_byte: Arc<AtomicU64>,
    pub downloaded_bytes: Arc<AtomicU64>,
    pub cancel_flag: Arc<AtomicBool>,
    pub unbounded: bool,
}

pub struct SegmentWorker {
    pub http: Arc<HttpClient>,
    pub writer: Arc<ChunkWriter>,
    pub limiter: Arc<SpeedLimiter>,
    pub retry_policy: RetryPolicy,
}

impl SegmentWorker {
    pub fn new(
        http: Arc<HttpClient>,
        writer: Arc<ChunkWriter>,
        limiter: Arc<SpeedLimiter>,
        retry_policy: RetryPolicy,
    ) -> Self {
        Self {
            http,
            writer,
            limiter,
            retry_policy,
        }
    }

    pub async fn run(&self, ctx: SegmentWorkerContext) -> Result<()> {
        let mut attempt = 0u32;
        loop {
            if ctx.cancel_flag.load(Ordering::Relaxed) {
                return Err(CoreError::Cancelled);
            }
            match self.stream_once(&ctx).await {
                Ok(()) => return Ok(()),
                Err(CoreError::Cancelled) => return Err(CoreError::Cancelled),
                Err(err) => {
                    if attempt >= self.retry_policy.max_retries {
                        return Err(err);
                    }
                    let delay = self.retry_policy.backoff_duration(attempt);
                    attempt += 1;
                    tokio::time::sleep(delay).await;
                }
            }
        }
    }

    async fn stream_once(&self, ctx: &SegmentWorkerContext) -> Result<()> {
        let already = ctx.downloaded_bytes.load(Ordering::Relaxed);
        let current_pos = ctx.start_byte.saturating_add(already);
        let initial_end = ctx.end_byte.load(Ordering::Acquire);

        if !ctx.unbounded && current_pos > initial_end {
            return Ok(());
        }
        let range_end = if ctx.unbounded { None } else { Some(initial_end) };
        let resp = self
            .http
            .fetch_range(&ctx.url, &ctx.headers, current_pos, range_end)
            .await?;

        let mut write_buf = WorkerWriteBuffer::new(Arc::clone(&self.writer), current_pos);
        let res = self.consume_response(ctx, resp, current_pos, &mut write_buf).await;
        let flushed = write_buf.flush().await?;
        if flushed > 0 {
            ctx.downloaded_bytes.fetch_add(flushed, Ordering::Relaxed);
        }
        res
    }

    async fn consume_response(
        &self,
        ctx: &SegmentWorkerContext,
        resp: reqwest::Response,
        mut pos: u64,
        write_buf: &mut WorkerWriteBuffer,
    ) -> Result<()> {
        let mut stream = resp.bytes_stream();
        while let Some(chunk_res) = stream.next().await {
            if ctx.cancel_flag.load(Ordering::Relaxed) {
                return Err(CoreError::Cancelled);
            }
            let chunk = chunk_res?;
            if chunk.is_empty() {
                continue;
            }
            let write_slice = if ctx.unbounded {
                &chunk[..]
            } else {
                let live_end = ctx.end_byte.load(Ordering::Relaxed);
                if pos > live_end {
                    return Ok(());
                }
                let max_allow = (live_end - pos + 1) as usize;
                &chunk[..chunk.len().min(max_allow)]
            };

            self.limiter.acquire(write_slice.len()).await;
            let flushed = write_buf.push(write_slice).await?;
            if flushed > 0 {
                ctx.downloaded_bytes.fetch_add(flushed, Ordering::Relaxed);
            }
            pos += write_slice.len() as u64;

            if !ctx.unbounded && pos > ctx.end_byte.load(Ordering::Relaxed) {
                return Ok(());
            }
        }
        Ok(())
    }
}
