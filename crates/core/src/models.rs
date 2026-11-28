use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DownloadStatus {
    Queued,
    Connecting,
    Downloading,
    Paused,
    Verifying,
    Completed,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ChecksumAlgo {
    Md5,
    Sha256,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChecksumSpec {
    pub algo: ChecksumAlgo,
    pub expected_hex: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ProxyConfig {
    #[default]
    None,
    Http {
        host: String,
        port: u16,
        username: Option<String>,
        password: Option<String>,
    },
    Socks5 {
        host: String,
        port: u16,
        username: Option<String>,
        password: Option<String>,
    },
}

impl ProxyConfig {
    pub fn to_proxy_url(&self) -> Option<String> {
        match self {
            Self::None => None,
            Self::Http { host, port, .. } if !host.trim().is_empty() => {
                Some(format!("http://{}:{port}", host.trim()))
            }
            Self::Socks5 { host, port, .. } if !host.trim().is_empty() => {
                Some(format!("socks5h://{}:{port}", host.trim()))
            }
            _ => None,
        }
    }

    pub fn credentials(&self) -> Option<(&str, &str)> {
        match self {
            Self::Http {
                username: Some(u),
                password,
                ..
            }
            | Self::Socks5 {
                username: Some(u),
                password,
                ..
            } if !u.trim().is_empty() => Some((u.trim(), password.as_deref().unwrap_or(""))),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SegmentState {
    pub id: u8,
    pub start_byte: u64,
    pub end_byte: u64,
    pub downloaded_bytes: u64,
    pub completed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DownloadRequest {
    pub url: String,
    pub headers: HashMap<String, String>,
    pub target_dir: PathBuf,
    pub filename: Option<String>,
    pub max_connections: u8,
    pub checksum: Option<ChecksumSpec>,
    pub priority: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DownloadTask {
    pub id: Uuid,
    pub url: String,
    pub filename: String,
    pub target_path: PathBuf,
    pub total_bytes: Option<u64>,
    pub downloaded_bytes: u64,
    pub status: DownloadStatus,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub supports_range: bool,
    pub max_connections: u8,
    pub headers: HashMap<String, String>,
    pub segments: Vec<SegmentState>,
    pub checksum: Option<ChecksumSpec>,
    pub priority: i32,
    pub created_at_epoch_ms: i64,
    pub error_message: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DownloadProgressSnapshot {
    pub id: Uuid,
    pub status: DownloadStatus,
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
    pub speed_bps: u64,
    pub segments: Vec<SegmentState>,
}
