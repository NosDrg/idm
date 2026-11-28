use crate::engine::dynamic_segmenter::{ActiveSegmentSlot, DynamicSegmenter};
use crate::engine::retry_policy::RetryPolicy;
use crate::engine::speed_limiter::SpeedLimiter;
use crate::engine::worker::{SegmentWorker, SegmentWorkerContext};
use crate::error::{CoreError, Result};
use crate::ipc::named_pipe_server::is_hls_url_or_mime;
use crate::models::{
    DownloadProgressSnapshot, DownloadRequest, DownloadStatus, DownloadTask, SegmentState,
};
use crate::protocol::header_inspector::sanitize_filename;
use crate::protocol::hls_parser::download_hls_stream;
use crate::protocol::http_client::HttpClient;
use crate::storage::checksum::verify_file_checksum;
use crate::storage::chunk_writer::ChunkWriter;
use crate::traits::{Downloader, StorageRepo};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::task::JoinSet;
use uuid::Uuid;

pub struct LiveJobState {
    pub cancel_flag: Arc<AtomicBool>,
    pub slots: Arc<RwLock<Vec<ActiveSegmentSlot>>>,
    pub total_bytes: Option<u64>,
    pub speed_bps: Arc<AtomicU64>,
}

pub struct DownloadManager {
    pub repo: Arc<dyn StorageRepo>,
    pub http_client: Arc<HttpClient>,
    pub speed_limiter: Arc<SpeedLimiter>,
    pub active_jobs: Arc<RwLock<HashMap<Uuid, Arc<LiveJobState>>>>,
}

impl DownloadManager {
    pub fn new(repo: Arc<dyn StorageRepo>, http_client: Arc<HttpClient>) -> Self {
        Self {
            repo,
            http_client,
            speed_limiter: Arc::new(SpeedLimiter::new(None)),
            active_jobs: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    fn spawn_job(&self, task: DownloadTask) {
        let repo = Arc::clone(&self.repo);
        let http = Arc::clone(&self.http_client);
        let limiter = Arc::clone(&self.speed_limiter);
        let active_jobs = Arc::clone(&self.active_jobs);

        let initial_slots: Vec<ActiveSegmentSlot> =
            task.segments.iter().map(ActiveSegmentSlot::from_state).collect();
        let job_state = Arc::new(LiveJobState {
            cancel_flag: Arc::new(AtomicBool::new(false)),
            slots: Arc::new(RwLock::new(initial_slots)),
            total_bytes: task.total_bytes,
            speed_bps: Arc::new(AtomicU64::new(0)),
        });

        if let Ok(mut map) = active_jobs.write() {
            map.insert(task.id, Arc::clone(&job_state));
        }

        tokio::spawn(async move {
            let id = task.id;
            let outcome = execute_download(task, Arc::clone(&repo), http, limiter, job_state).await;
            if let Ok(mut map) = active_jobs.write() {
                map.remove(&id);
            }
            if let Err(err) = outcome {
                if !matches!(err, CoreError::Cancelled) {
                    let _ = repo
                        .update_task_status(id, DownloadStatus::Failed, Some(err.to_string()))
                        .await;
                }
            }
        });
    }
}

#[async_trait::async_trait]
impl Downloader for DownloadManager {
    async fn enqueue(&self, req: DownloadRequest) -> Result<Uuid> {
        let meta = self.http_client.probe(&req.url, &req.headers).await?;
        let filename = req
            .filename
            .as_deref()
            .map(sanitize_filename)
            .or(meta.suggested_filename)
            .unwrap_or_else(|| "download.bin".to_string());

        let target_path = req.target_dir.join(&filename);
        let max_conn = req.max_connections.clamp(1, 32);
        let segments = match (meta.content_length, meta.accepts_ranges) {
            (Some(total), true) if total > 0 => DynamicSegmenter::new(max_conn).initial_plan(total),
            (Some(total), false) if total > 0 => vec![SegmentState {
                id: 0,
                start_byte: 0,
                end_byte: total - 1,
                downloaded_bytes: 0,
                completed: false,
            }],
            _ => vec![SegmentState {
                id: 0,
                start_byte: 0,
                end_byte: 0,
                downloaded_bytes: 0,
                completed: false,
            }],
        };

        let task = DownloadTask {
            id: Uuid::new_v4(),
            url: meta.final_url,
            filename,
            target_path,
            total_bytes: meta.content_length,
            downloaded_bytes: 0,
            status: DownloadStatus::Downloading,
            etag: meta.etag,
            last_modified: meta.last_modified,
            supports_range: meta.accepts_ranges,
            max_connections: max_conn,
            headers: req.headers,
            segments,
            checksum: req.checksum,
            priority: req.priority,
            created_at_epoch_ms: epoch_ms(),
            error_message: None,
        };

        self.repo.insert_task(&task).await?;
        let id = task.id;
        self.spawn_job(task);
        Ok(id)
    }

    async fn pause(&self, id: Uuid) -> Result<()> {
        if let Ok(map) = self.active_jobs.read() {
            if let Some(job) = map.get(&id) {
                job.cancel_flag.store(true, Ordering::Release);
            }
        }
        self.repo
            .update_task_status(id, DownloadStatus::Paused, None)
            .await
    }

    async fn resume(&self, id: Uuid) -> Result<()> {
        let mut task = self
            .repo
            .get_task(id)
            .await?
            .ok_or(CoreError::NotFound(id))?;
        let meta = self.http_client.probe(&task.url, &task.headers).await?;

        let etag_changed = task.etag.is_some() && meta.etag.is_some() && task.etag != meta.etag;
        let lm_changed = task.last_modified.is_some()
            && meta.last_modified.is_some()
            && task.last_modified != meta.last_modified;

        if etag_changed || lm_changed || !task.supports_range {
            return Err(CoreError::ResourceChanged);
        }

        task.status = DownloadStatus::Downloading;
        task.error_message = None;
        self.repo
            .update_task_status(id, DownloadStatus::Downloading, None)
            .await?;
        self.spawn_job(task);
        Ok(())
    }

    async fn cancel(&self, id: Uuid, delete_file: bool) -> Result<()> {
        if let Ok(map) = self.active_jobs.read() {
            if let Some(job) = map.get(&id) {
                job.cancel_flag.store(true, Ordering::Release);
            }
        }
        if delete_file {
            if let Some(task) = self.repo.get_task(id).await? {
                let _ = tokio::fs::remove_file(&task.target_path).await;
            }
        }
        self.repo.delete_task(id).await
    }

    async fn snapshot(&self, id: Uuid) -> Result<DownloadProgressSnapshot> {
        let live_opt = self
            .active_jobs
            .read()
            .ok()
            .and_then(|map| map.get(&id).cloned());
        if let Some(job) = live_opt {
            let segments: Vec<SegmentState> = job
                .slots
                .read()
                .map(|s| s.iter().map(ActiveSegmentSlot::to_state).collect())
                .unwrap_or_default();
            let downloaded_bytes = segments.iter().map(|s| s.downloaded_bytes).sum();
            return Ok(DownloadProgressSnapshot {
                id,
                status: DownloadStatus::Downloading,
                downloaded_bytes,
                total_bytes: job.total_bytes,
                speed_bps: job.speed_bps.load(Ordering::Relaxed),
                segments,
            });
        }

        let task = self
            .repo
            .get_task(id)
            .await?
            .ok_or(CoreError::NotFound(id))?;
        Ok(DownloadProgressSnapshot {
            id: task.id,
            status: task.status,
            downloaded_bytes: task.downloaded_bytes,
            total_bytes: task.total_bytes,
            speed_bps: 0,
            segments: task.segments,
        })
    }

    async fn list_all(&self) -> Result<Vec<DownloadTask>> {
        self.repo.list_tasks().await
    }

    fn set_global_speed_limit(&self, bytes_per_sec: Option<u64>) {
        self.speed_limiter.set_rate(bytes_per_sec);
    }
}

async fn execute_download(
    task: DownloadTask,
    repo: Arc<dyn StorageRepo>,
    http: Arc<HttpClient>,
    limiter: Arc<SpeedLimiter>,
    job: Arc<LiveJobState>,
) -> Result<()> {
    if is_hls_url_or_mime(&task.url, None) {
        let counter = job
            .slots
            .read()
            .ok()
            .and_then(|s| s.first().map(|slot| Arc::clone(&slot.downloaded_bytes)))
            .unwrap_or_else(|| Arc::new(AtomicU64::new(0)));
        download_hls_stream(
            &http,
            &task.url,
            &task.headers,
            &task.target_path,
            &limiter,
            &counter,
            &job.cancel_flag,
        )
        .await?;
        sync_progress_to_repo(task.id, &job, &repo).await;
        repo.update_task_status(task.id, DownloadStatus::Completed, None)
            .await?;
        return Ok(());
    }

    let writer = Arc::new(ChunkWriter::open(&task.target_path, task.total_bytes)?);
    let worker = Arc::new(SegmentWorker::new(
        http,
        Arc::clone(&writer),
        limiter,
        RetryPolicy::default(),
    ));
    let segmenter = DynamicSegmenter::new(task.max_connections);
    let unbounded = task.total_bytes.is_none();

    let mut join_set = JoinSet::new();
    let initial_slots: Vec<ActiveSegmentSlot> = job
        .slots
        .read()
        .map(|s| s.clone())
        .unwrap_or_default();

    for slot in initial_slots {
        if !slot.to_state().completed || unbounded {
            spawn_slot_worker(&mut join_set, Arc::clone(&worker), &task, &slot, &job, unbounded);
        }
    }

    let mut next_id = task.segments.len() as u8;
    while let Some(joined) = join_set.join_next().await {
        sync_progress_to_repo(task.id, &job, &repo).await;
        let worker_res = joined.map_err(|e| CoreError::Protocol(e.to_string()))?;
        worker_res?;

        if !unbounded && task.supports_range && !job.cancel_flag.load(Ordering::Acquire) {
            let stolen_slot = job.slots.write().ok().and_then(|mut slots| {
                let state = segmenter.try_steal_work(&slots, next_id)?;
                next_id = next_id.saturating_add(1);
                let new_slot = ActiveSegmentSlot::from_state(&state);
                slots.push(new_slot.clone());
                Some(new_slot)
            });
            if let Some(new_slot) = stolen_slot {
                spawn_slot_worker(
                    &mut join_set,
                    Arc::clone(&worker),
                    &task,
                    &new_slot,
                    &job,
                    false,
                );
            }
        }
    }

    writer.flush()?;
    sync_progress_to_repo(task.id, &job, &repo).await;

    if let Some(ref spec) = task.checksum {
        repo.update_task_status(task.id, DownloadStatus::Verifying, None)
            .await?;
        verify_file_checksum(&task.target_path, spec).await?;
    }

    repo.update_task_status(task.id, DownloadStatus::Completed, None)
        .await?;
    Ok(())
}

fn spawn_slot_worker(
    join_set: &mut JoinSet<Result<()>>,
    worker: Arc<SegmentWorker>,
    task: &DownloadTask,
    slot: &ActiveSegmentSlot,
    job: &Arc<LiveJobState>,
    unbounded: bool,
) {
    let ctx = SegmentWorkerContext {
        segment_id: slot.id,
        url: task.url.clone(),
        headers: task.headers.clone(),
        start_byte: slot.start_byte,
        end_byte: Arc::clone(&slot.end_byte),
        downloaded_bytes: Arc::clone(&slot.downloaded_bytes),
        cancel_flag: Arc::clone(&job.cancel_flag),
        unbounded,
    };
    join_set.spawn(async move { worker.run(ctx).await });
}

async fn sync_progress_to_repo(
    id: Uuid,
    job: &Arc<LiveJobState>,
    repo: &Arc<dyn StorageRepo>,
) {
    let segments: Vec<SegmentState> = job
        .slots
        .read()
        .map(|s| s.iter().map(ActiveSegmentSlot::to_state).collect())
        .unwrap_or_default();
    let total_dl: u64 = segments.iter().map(|s| s.downloaded_bytes).sum();
    let _ = repo.update_segments(id, &segments, total_dl).await;
}

fn epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}
