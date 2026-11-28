use crate::models::{DownloadProgressSnapshot, DownloadTask};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use uuid::Uuid;

pub const NAMED_PIPE_PATH: &str = r"\\.\pipe\idm_core_ipc_v1";
pub const NATIVE_HOST_NAME: &str = "com.idm.native_host";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum IpcRequest {
    Ping,
    ShowWindow,
    InterceptDownload {
        url: String,
        filename: Option<String>,
        referrer: Option<String>,
        cookies: Option<String>,
        user_agent: Option<String>,
        headers: HashMap<String, String>,
    },
    ReportMediaStream {
        tab_url: String,
        media_url: String,
        mime_type: String,
        headers: HashMap<String, String>,
    },
    Pause {
        id: Uuid,
    },
    Resume {
        id: Uuid,
    },
    RefreshUrl {
        id: Uuid,
        new_url: String,
        headers: Option<HashMap<String, String>>,
    },
    Cancel {
        id: Uuid,
        delete_file: bool,
    },
    GetStatus {
        id: Uuid,
    },
    ListDownloads,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum IpcResponse {
    Pong,
    Enqueued {
        id: Uuid,
    },
    MediaRecorded,
    Status {
        snapshot: DownloadProgressSnapshot,
    },
    DownloadsList {
        tasks: Vec<DownloadTask>,
    },
    Ok,
    Error {
        message: String,
    },
}
