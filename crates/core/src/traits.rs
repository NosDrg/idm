use crate::error::Result;
use crate::ipc::protocol_schema::{IpcRequest, IpcResponse};
use crate::models::{
    ChecksumSpec, DownloadProgressSnapshot, DownloadRequest, DownloadStatus, DownloadTask,
    SegmentState,
};
use async_trait::async_trait;
use std::collections::HashMap;
use uuid::Uuid;

#[async_trait]
pub trait Downloader: Send + Sync {
    async fn enqueue(&self, req: DownloadRequest) -> Result<Uuid>;
    async fn pause(&self, id: Uuid) -> Result<()>;
    async fn resume(&self, id: Uuid) -> Result<()>;
    async fn refresh_download_url(
        &self,
        id: Uuid,
        new_url: String,
        new_headers: Option<HashMap<String, String>>,
    ) -> Result<()>;
    async fn update_task_checksum(&self, id: Uuid, checksum: Option<ChecksumSpec>) -> Result<()>;
    async fn cancel(&self, id: Uuid, delete_file: bool) -> Result<()>;
    async fn snapshot(&self, id: Uuid) -> Result<DownloadProgressSnapshot>;
    async fn list_all(&self) -> Result<Vec<DownloadTask>>;
    fn set_global_speed_limit(&self, bytes_per_sec: Option<u64>);
}

#[async_trait]
pub trait StorageRepo: Send + Sync {
    async fn insert_task(&self, task: &DownloadTask) -> Result<()>;
    async fn update_task_status(&self, id: Uuid, status: DownloadStatus, err: Option<String>) -> Result<()>;
    async fn update_task_url(
        &self,
        id: Uuid,
        new_url: &str,
        new_headers: &HashMap<String, String>,
        etag: Option<String>,
        last_modified: Option<String>,
    ) -> Result<()>;
    async fn update_task_checksum(&self, id: Uuid, checksum: Option<ChecksumSpec>) -> Result<()>;
    async fn update_segments(&self, id: Uuid, segments: &[SegmentState], downloaded_bytes: u64) -> Result<()>;
    async fn get_task(&self, id: Uuid) -> Result<Option<DownloadTask>>;
    async fn list_tasks(&self) -> Result<Vec<DownloadTask>>;
    async fn delete_task(&self, id: Uuid) -> Result<()>;
}

#[async_trait]
pub trait IpcTransport: Send + Sync {
    async fn serve(&self) -> Result<()>;
    async fn dispatch(&self, request: IpcRequest) -> IpcResponse;
}
