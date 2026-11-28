use crate::error::Result;
use crate::ipc::protocol_schema::{IpcRequest, IpcResponse};
use crate::models::{DownloadRequest, SegmentState};
use crate::protocol::header_inspector::extract_filename_from_url;
use crate::traits::{Downloader, IpcTransport};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::windows::named_pipe::{ServerOptions, NamedPipeServer as TokioPipeServer};

#[derive(Debug, Clone)]
pub struct DetectedMediaStream {
    pub tab_url: String,
    pub media_url: String,
    pub mime_type: String,
    pub headers: HashMap<String, String>,
}

pub struct NamedPipeServer {
    pub pipe_name: String,
    pub downloader: Arc<dyn Downloader>,
    pub default_download_dir: PathBuf,
    pub detected_media: Arc<Mutex<Vec<DetectedMediaStream>>>,
    pub show_window_requested: Arc<AtomicBool>,
}

impl NamedPipeServer {
    pub fn new(pipe_name: impl Into<String>, downloader: Arc<dyn Downloader>) -> Self {
        let default_dir = std::env::var_os("USERPROFILE")
            .map(PathBuf::from)
            .map(|p| p.join("Downloads"))
            .unwrap_or_else(|| PathBuf::from("."));

        Self {
            pipe_name: pipe_name.into(),
            downloader,
            default_download_dir: default_dir,
            detected_media: Arc::new(Mutex::new(Vec::new())),
            show_window_requested: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn take_show_window_request(&self) -> bool {
        self.show_window_requested.swap(false, Ordering::AcqRel)
    }

    pub fn with_download_dir(mut self, dir: PathBuf) -> Self {
        self.default_download_dir = dir;
        self
    }

    pub fn recent_media_streams(&self) -> Vec<DetectedMediaStream> {
        self.detected_media
            .lock()
            .map(|list| list.clone())
            .unwrap_or_default()
    }
}

#[async_trait::async_trait]
impl IpcTransport for NamedPipeServer {
    async fn serve(&self) -> Result<()> {
        let mut first = true;
        loop {
            let server = ServerOptions::new()
                .first_pipe_instance(first)
                .create(&self.pipe_name)?;
            first = false;

            server.connect().await?;
            let peer_handler = Self {
                pipe_name: self.pipe_name.clone(),
                downloader: Arc::clone(&self.downloader),
                default_download_dir: self.default_download_dir.clone(),
                detected_media: Arc::clone(&self.detected_media),
                show_window_requested: Arc::clone(&self.show_window_requested),
            };

            tokio::spawn(async move {
                let _ = handle_pipe_connection(server, peer_handler).await;
            });
        }
    }

    async fn dispatch(&self, request: IpcRequest) -> IpcResponse {
        match request {
            IpcRequest::Ping => IpcResponse::Pong,
            IpcRequest::ShowWindow => {
                self.show_window_requested.store(true, Ordering::Release);
                IpcResponse::Ok
            }
            IpcRequest::InterceptDownload {
                url,
                filename,
                referrer,
                cookies,
                user_agent,
                mut headers,
            } => {
                if let Some(r) = referrer {
                    headers.entry("Referer".into()).or_insert(r);
                }
                if let Some(c) = cookies {
                    headers.entry("Cookie".into()).or_insert(c);
                }
                if let Some(ua) = user_agent {
                    headers.entry("User-Agent".into()).or_insert(ua);
                }
                let req = DownloadRequest {
                    url,
                    headers,
                    target_dir: self.default_download_dir.clone(),
                    filename,
                    max_connections: 8,
                    checksum: None,
                    priority: 0,
                };
                match self.downloader.enqueue(req).await {
                    Ok(id) => IpcResponse::Enqueued { id },
                    Err(e) => IpcResponse::Error {
                        message: e.to_string(),
                    },
                }
            }
            IpcRequest::ReportMediaStream {
                tab_url,
                media_url,
                mime_type,
                headers,
            } => {
                if let Ok(mut list) = self.detected_media.lock() {
                    if !list.iter().any(|m| m.media_url == media_url) {
                        list.push(DetectedMediaStream {
                            tab_url,
                            media_url,
                            mime_type,
                            headers,
                        });
                    }
                }
                IpcResponse::MediaRecorded
            }
            IpcRequest::Pause { id } => match self.downloader.pause(id).await {
                Ok(()) => IpcResponse::Ok,
                Err(e) => IpcResponse::Error {
                    message: e.to_string(),
                },
            },
            IpcRequest::Resume { id } => match self.downloader.resume(id).await {
                Ok(()) => IpcResponse::Ok,
                Err(e) => IpcResponse::Error {
                    message: e.to_string(),
                },
            },
            IpcRequest::RefreshUrl {
                id,
                new_url,
                headers,
            } => match self.downloader.refresh_download_url(id, new_url, headers).await {
                Ok(()) => IpcResponse::Ok,
                Err(e) => IpcResponse::Error {
                    message: e.to_string(),
                },
            },
            IpcRequest::Cancel { id, delete_file } => {
                match self.downloader.cancel(id, delete_file).await {
                    Ok(()) => IpcResponse::Ok,
                    Err(e) => IpcResponse::Error {
                        message: e.to_string(),
                    },
                }
            }
            IpcRequest::GetStatus { id } => match self.downloader.snapshot(id).await {
                Ok(snapshot) => IpcResponse::Status { snapshot },
                Err(e) => IpcResponse::Error {
                    message: e.to_string(),
                },
            },
            IpcRequest::ListDownloads => match self.downloader.list_all().await {
                Ok(tasks) => IpcResponse::DownloadsList { tasks },
                Err(e) => IpcResponse::Error {
                    message: e.to_string(),
                },
            },
        }
    }
}

async fn handle_pipe_connection(pipe: TokioPipeServer, server: NamedPipeServer) -> Result<()> {
    let (reader, mut writer) = tokio::io::split(pipe);
    let mut buf_reader = BufReader::new(reader);
    let mut line = String::new();

    while buf_reader.read_line(&mut line).await? > 0 {
        let trimmed = line.trim();
        if !trimmed.is_empty() {
            let response = match serde_json::from_str::<IpcRequest>(trimmed) {
                Ok(req) => server.dispatch(req).await,
                Err(e) => IpcResponse::Error {
                    message: format!("Invalid IPC JSON: {e}"),
                },
            };
            let mut resp_bytes = serde_json::to_vec(&response)?;
            resp_bytes.push(b'\n');
            writer.write_all(&resp_bytes).await?;
            writer.flush().await?;
        }
        line.clear();
    }
    Ok(())
}

pub fn is_hls_url_or_mime(url: &str, content_type: Option<&str>) -> bool {
    let lower_url = url.to_ascii_lowercase();
    if lower_url.contains(".m3u8") {
        return true;
    }
    if let Some(ct) = content_type {
        let lower_ct = ct.to_ascii_lowercase();
        if lower_ct.contains("mpegurl") {
            return true;
        }
    }
    let _ = SegmentState {
        id: 0,
        start_byte: 0,
        end_byte: 0,
        downloaded_bytes: 0,
        completed: false,
    };
    let _ = extract_filename_from_url(url);
    false
}
