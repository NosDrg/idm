use bytes::Bytes;
use http::{header, Method, Request, Response, StatusCode};
use http_body::{Body, Frame};
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use sha2::{Digest, Sha256};
use std::convert::Infallible;
use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::time::Sleep;

const PATTERN_LEN: usize = 64 * 1024;
static PATTERN_BYTES: OnceLock<Bytes> = OnceLock::new();

pub fn get_pattern() -> &'static Bytes {
    PATTERN_BYTES.get_or_init(|| {
        let mut v = Vec::with_capacity(PATTERN_LEN);
        for i in 0..PATTERN_LEN {
            v.push(((i as u64).wrapping_mul(6364136223846793005).wrapping_add(1) >> 32) as u8);
        }
        Bytes::from(v)
    })
}

pub fn expected_sha256_hex(total_size: u64) -> String {
    let pat = get_pattern();
    let mut hasher = Sha256::new();
    let mut rem = total_size;
    while rem > 0 {
        let take = (rem as usize).min(PATTERN_LEN);
        hasher.update(&pat[..take]);
        rem -= take as u64;
    }
    hex::encode(hasher.finalize())
}

pub struct ServerConfig {
    pub total_size: u64,
    pub base_delay_ms: AtomicU64,
    pub jitter_ms: AtomicU64,
    pub drop_after_bytes: AtomicU64,
    pub drops_remaining: AtomicU32,
    pub drops_triggered: AtomicU32,
    pub conn_counter: AtomicU64,
}

impl ServerConfig {
    pub fn new(total_size: u64) -> Arc<Self> {
        Arc::new(Self {
            total_size,
            base_delay_ms: AtomicU64::new(0),
            jitter_ms: AtomicU64::new(0),
            drop_after_bytes: AtomicU64::new(0),
            drops_remaining: AtomicU32::new(0),
            drops_triggered: AtomicU32::new(0),
            conn_counter: AtomicU64::new(0),
        })
    }

    pub fn configure_faults(&self, base_ms: u64, jitter_ms: u64, drop_after: u64, max_drops: u32) {
        self.base_delay_ms.store(base_ms, Ordering::Release);
        self.jitter_ms.store(jitter_ms, Ordering::Release);
        self.drop_after_bytes.store(drop_after, Ordering::Release);
        self.drops_remaining.store(max_drops, Ordering::Release);
        self.drops_triggered.store(0, Ordering::Release);
    }
}

pub struct VirtualBody {
    pos: u64,
    end_inclusive: u64,
    sent_in_req: u64,
    drop_limit: Option<u64>,
    chunk_delay_ms: u64,
    sleep: Option<Pin<Box<Sleep>>>,
}

impl VirtualBody {
    pub fn empty() -> Self {
        Self {
            pos: 1,
            end_inclusive: 0,
            sent_in_req: 0,
            drop_limit: None,
            chunk_delay_ms: 0,
            sleep: None,
        }
    }
}

impl Body for VirtualBody {
    type Data = Bytes;
    type Error = std::io::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        if let Some(sleep) = self.sleep.as_mut() {
            if sleep.as_mut().poll(cx).is_pending() {
                return Poll::Pending;
            }
            self.sleep = None;
        }
        if self.pos > self.end_inclusive {
            return Poll::Ready(None);
        }
        if let Some(limit) = self.drop_limit {
            if self.sent_in_req >= limit {
                return Poll::Ready(Some(Err(std::io::Error::new(
                    std::io::ErrorKind::ConnectionReset,
                    "fault injection TCP drop",
                ))));
            }
        }
        if self.chunk_delay_ms > 0 && self.sent_in_req > 0 {
            let mut sleep = Box::pin(tokio::time::sleep(Duration::from_millis(self.chunk_delay_ms)));
            self.chunk_delay_ms = 0;
            if sleep.as_mut().poll(cx).is_pending() {
                self.sleep = Some(sleep);
                return Poll::Pending;
            }
        }
        let pat_offset = (self.pos as usize) & (PATTERN_LEN - 1);
        let max_pat = PATTERN_LEN - pat_offset;
        let rem_total = (self.end_inclusive - self.pos + 1) as usize;
        let len = max_pat.min(rem_total);
        let slice = get_pattern().slice(pat_offset..pat_offset + len);
        self.pos += len as u64;
        self.sent_in_req += len as u64;
        Poll::Ready(Some(Ok(Frame::data(slice))))
    }
}

pub async fn start_mock_server(cfg: Arc<ServerConfig>) -> anyhow::Result<SocketAddr> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let _ = stream.set_nodelay(true);
            let io = TokioIo::new(stream);
            let cfg_clone = Arc::clone(&cfg);
            tokio::spawn(async move {
                let svc = service_fn(move |req| handle_request(req, Arc::clone(&cfg_clone)));
                let _ = http1::Builder::new().serve_connection(io, svc).await;
            });
        }
    });
    Ok(addr)
}

async fn handle_request(
    req: Request<Incoming>,
    cfg: Arc<ServerConfig>,
) -> Result<Response<VirtualBody>, Infallible> {
    let total = cfg.total_size;
    let etag = format!("\"bench-etag-{total}\"");
    if *req.method() == Method::HEAD {
        return Ok(build_head_response(total, &etag));
    }
    let range_hdr = req
        .headers()
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok());
    let (status, start, end) = parse_byte_range(range_hdr, total);
    let len = end.saturating_sub(start) + 1;
    let body = build_virtual_body(&cfg, start, end, len);
    let mut builder = Response::builder()
        .status(status)
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::ETAG, etag)
        .header(header::CONTENT_LENGTH, len.to_string())
        .header(header::CONTENT_TYPE, "application/octet-stream");
    if status == StatusCode::PARTIAL_CONTENT {
        builder = builder.header(
            header::CONTENT_RANGE,
            format!("bytes {start}-{end}/{total}"),
        );
    }
    Ok(builder.body(body).unwrap())
}

fn build_head_response(total: u64, etag: &str) -> Response<VirtualBody> {
    Response::builder()
        .status(StatusCode::OK)
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::ETAG, etag)
        .header(header::CONTENT_LENGTH, total.to_string())
        .body(VirtualBody::empty())
        .unwrap()
}

fn parse_byte_range(hdr: Option<&str>, total: u64) -> (StatusCode, u64, u64) {
    if let Some(s) = hdr.and_then(|h| h.strip_prefix("bytes=")) {
        if let Some((start_s, end_s)) = s.split_once('-') {
            if let Ok(start) = start_s.trim().parse::<u64>() {
                let end = end_s
                    .trim()
                    .parse::<u64>()
                    .unwrap_or(total - 1)
                    .min(total - 1);
                if start <= end {
                    return (StatusCode::PARTIAL_CONTENT, start, end);
                }
            }
        }
    }
    (StatusCode::OK, 0, total.saturating_sub(1))
}

fn build_virtual_body(cfg: &ServerConfig, start: u64, end: u64, len: u64) -> VirtualBody {
    let cid = cfg.conn_counter.fetch_add(1, Ordering::Relaxed);
    let base_ms = cfg.base_delay_ms.load(Ordering::Acquire);
    let jitter_ms = cfg.jitter_ms.load(Ordering::Acquire);
    let delay = if base_ms > 0 || jitter_ms > 0 {
        base_ms + (cid.wrapping_mul(17) % jitter_ms.max(1))
    } else {
        0
    };
    let drop_after = cfg.drop_after_bytes.load(Ordering::Acquire);
    let mut drop_limit = None;
    if drop_after > 0 && len > drop_after && try_consume_drop(&cfg.drops_remaining) {
        cfg.drops_triggered.fetch_add(1, Ordering::AcqRel);
        drop_limit = Some(drop_after);
    }
    VirtualBody {
        pos: start,
        end_inclusive: end,
        sent_in_req: 0,
        drop_limit,
        chunk_delay_ms: delay,
        sleep: None,
    }
}

fn try_consume_drop(rem: &AtomicU32) -> bool {
    loop {
        let cur = rem.load(Ordering::Acquire);
        if cur == 0 {
            return false;
        }
        if rem
            .compare_exchange(cur, cur - 1, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            return true;
        }
    }
}
