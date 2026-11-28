use crate::engine::speed_limiter::SpeedLimiter;
use crate::error::{CoreError, Result};
use crate::protocol::http_client::HttpClient;
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use tokio::fs::OpenOptions;
use tokio::io::AsyncWriteExt;
use url::Url;

#[derive(Debug, Clone)]
pub struct HlsSegment {
    pub sequence: u64,
    pub duration_secs: f64,
    pub uri: String,
}

#[derive(Debug, Clone)]
pub struct HlsVariant {
    pub bandwidth: u64,
    pub resolution: Option<(u32, u32)>,
    pub uri: String,
}

#[derive(Debug, Clone)]
pub enum HlsPlaylist {
    Master(Vec<HlsVariant>),
    Media(Vec<HlsSegment>),
}

pub fn parse_m3u8(base_url: &str, manifest_text: &str) -> Result<HlsPlaylist> {
    let base = Url::parse(base_url)?;
    let lines: Vec<&str> = manifest_text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();

    if !lines.first().map(|l| l.starts_with("#EXTM3U")).unwrap_or(false) {
        return Err(CoreError::Protocol("Invalid M3U8 header".into()));
    }

    let is_master = lines.iter().any(|l| l.starts_with("#EXT-X-STREAM-INF"));
    if is_master {
        parse_master_playlist(&base, &lines)
    } else {
        parse_media_playlist(&base, &lines)
    }
}

fn parse_master_playlist(base: &Url, lines: &[&str]) -> Result<HlsPlaylist> {
    let mut variants = Vec::new();
    let mut idx = 0;
    while idx < lines.len() {
        let line = lines[idx];
        if let Some(attrs) = line.strip_prefix("#EXT-X-STREAM-INF:") {
            let bandwidth = parse_attr_u64(attrs, "BANDWIDTH").unwrap_or(0);
            let resolution = parse_resolution_attr(attrs);
            if idx + 1 < lines.len() && !lines[idx + 1].starts_with('#') {
                let uri = resolve_uri(base, lines[idx + 1])?;
                variants.push(HlsVariant {
                    bandwidth,
                    resolution,
                    uri,
                });
                idx += 2;
                continue;
            }
        }
        idx += 1;
    }
    Ok(HlsPlaylist::Master(variants))
}

fn parse_media_playlist(base: &Url, lines: &[&str]) -> Result<HlsPlaylist> {
    let mut segments = Vec::new();
    let mut seq = 0u64;
    for line in lines {
        if let Some(val) = line.strip_prefix("#EXT-X-MEDIA-SEQUENCE:") {
            seq = val.trim().parse::<u64>().unwrap_or(0);
        }
    }

    let mut idx = 0;
    while idx < lines.len() {
        let line = lines[idx];
        if let Some(inf) = line.strip_prefix("#EXTINF:") {
            let dur_str = inf.split(',').next().unwrap_or("0");
            let duration_secs = dur_str.trim().parse::<f64>().unwrap_or(0.0);
            if idx + 1 < lines.len() && !lines[idx + 1].starts_with('#') {
                let uri = resolve_uri(base, lines[idx + 1])?;
                segments.push(HlsSegment {
                    sequence: seq,
                    duration_secs,
                    uri,
                });
                seq += 1;
                idx += 2;
                continue;
            }
        }
        idx += 1;
    }
    Ok(HlsPlaylist::Media(segments))
}

fn resolve_uri(base: &Url, raw: &str) -> Result<String> {
    if raw.starts_with("http://") || raw.starts_with("https://") {
        return Ok(raw.to_string());
    }
    Ok(base.join(raw)?.to_string())
}

fn parse_attr_u64(attrs: &str, key: &str) -> Option<u64> {
    for part in attrs.split(',') {
        let (k, v) = part.trim().split_once('=')?;
        if k.trim().eq_ignore_ascii_case(key) {
            return v.trim().trim_matches('"').parse::<u64>().ok();
        }
    }
    None
}

fn parse_resolution_attr(attrs: &str) -> Option<(u32, u32)> {
    for part in attrs.split(',') {
        if let Some((k, v)) = part.trim().split_once('=') {
            if k.trim().eq_ignore_ascii_case("RESOLUTION") {
                let (w, h) = v.trim().split_once('x')?;
                return Some((w.parse().ok()?, h.parse().ok()?));
            }
        }
    }
    None
}

pub async fn download_hls_stream(
    http: &HttpClient,
    manifest_url: &str,
    headers: &HashMap<String, String>,
    target_path: &Path,
    limiter: &SpeedLimiter,
    downloaded_counter: &Arc<AtomicU64>,
    cancel_flag: &Arc<AtomicBool>,
) -> Result<()> {
    let resp = http.fetch_range(manifest_url, headers, 0, None).await?;
    let body = resp.text().await?;
    let segments = match parse_m3u8(manifest_url, &body)? {
        HlsPlaylist::Media(segs) => segs,
        HlsPlaylist::Master(mut variants) => {
            variants.sort_by_key(|a| std::cmp::Reverse(a.bandwidth));
            let best = variants
                .first()
                .ok_or_else(|| CoreError::Protocol("Empty HLS master playlist".into()))?;
            let sub_resp = http.fetch_range(&best.uri, headers, 0, None).await?;
            let sub_body = sub_resp.text().await?;
            match parse_m3u8(&best.uri, &sub_body)? {
                HlsPlaylist::Media(segs) => segs,
                HlsPlaylist::Master(_) => {
                    return Err(CoreError::Protocol("Nested master playlist unsupported".into()))
                }
            }
        }
    };

    if let Some(parent) = target_path.parent() {
        if !parent.as_os_str().is_empty() {
            tokio::fs::create_dir_all(parent).await?;
        }
    }
    let mut out_file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(target_path)
        .await?;

    for seg in segments {
        if cancel_flag.load(Ordering::Acquire) {
            return Err(CoreError::Cancelled);
        }
        let seg_resp = http.fetch_range(&seg.uri, headers, 0, None).await?;
        let bytes = seg_resp.bytes().await?;
        limiter.acquire(bytes.len()).await;
        out_file.write_all(&bytes).await?;
        downloaded_counter.fetch_add(bytes.len() as u64, Ordering::Release);
    }
    out_file.flush().await?;
    Ok(())
}
