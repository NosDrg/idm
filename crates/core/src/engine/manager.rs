use crate::engine::dynamic_segmenter::{ActiveSegmentSlot, DynamicSegmenter};
use crate::engine::retry_policy::RetryPolicy;
use crate::engine::speed_limiter::SpeedLimiter;
use crate::engine::worker::{SegmentWorker, SegmentWorkerContext};
use crate::error::{CoreError, Result};
use crate::ipc::named_pipe_server::is_hls_url_or_mime;
use crate::models::{
    ChecksumSpec, DownloadProgressSnapshot, DownloadRequest, DownloadStatus, DownloadTask,
    SegmentState,
};
use crate::protocol::header_inspector::sanitize_filename;
use crate::protocol::hls_parser::{download_hls_stream, hls_temp_dir};
use crate::protocol::http_client::HttpClient;
use crate::storage::checksum::verify_file_checksum;
use crate::storage::chunk_writer::ChunkWriter;
use crate::storage::file_allocator::{part_file_path, resolve_target_directory};
use crate::traits::{Downloader, StorageRepo};
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::Notify;
use tokio::task::JoinSet;
use uuid::Uuid;

pub struct LiveJobState {
    pub cancel_flag: Arc<AtomicBool>,
    pub done_flag: Arc<AtomicBool>,
    pub done_notify: Arc<Notify>,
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
            done_flag: Arc::new(AtomicBool::new(false)),
            done_notify: Arc::new(Notify::new()),
            slots: Arc::new(RwLock::new(initial_slots)),
            total_bytes: task.total_bytes,
            speed_bps: Arc::new(AtomicU64::new(0)),
        });

        if let Ok(mut map) = active_jobs.write() {
            map.insert(task.id, Arc::clone(&job_state));
        }

        tokio::spawn(async move {
            let id = task.id;
            let outcome =
                execute_download(task, Arc::clone(&repo), http, limiter, Arc::clone(&job_state))
                    .await;
            sync_progress_to_repo(id, &job_state, &repo).await;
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
            job_state.done_flag.store(true, Ordering::Release);
            job_state.done_notify.notify_waiters();
        });
    }

    async fn stop_and_await_job(&self, id: Uuid) {
        let job_opt = self
            .active_jobs
            .read()
            .ok()
            .and_then(|map| map.get(&id).cloned());
        if let Some(job) = job_opt {
            job.cancel_flag.store(true, Ordering::Release);
            let notified = job.done_notify.notified();
            if !job.done_flag.load(Ordering::Acquire) {
                let _ = tokio::time::timeout(Duration::from_secs(5), notified).await;
            }
        }
    }
}

#[async_trait::async_trait]
impl Downloader for DownloadManager {
    async fn enqueue(&self, req: DownloadRequest) -> Result<Uuid> {
        let meta = self.http_client.probe(&req.url, &req.headers).await?;
        let is_hls = is_hls_url_or_mime(&meta.final_url, meta.content_type.as_deref())
            || is_hls_url_or_mime(&req.url, meta.content_type.as_deref());
        let raw_name = req
            .filename
            .as_deref()
            .map(sanitize_filename)
            .or(meta.suggested_filename)
            .unwrap_or_else(|| if is_hls { "stream.mp4".into() } else { "download.bin".into() });
        let filename = if is_hls {
            ensure_mp4_extension(&raw_name)
        } else {
            raw_name
        };

        let target_dir = resolve_target_directory(&req.target_dir, &filename)?;
        let target_path = target_dir.join(&filename);
        let max_conn = req.max_connections.clamp(1, 32);
        let segments = build_initial_segments(meta.content_length, meta.accepts_ranges, max_conn);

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
        self.stop_and_await_job(id).await;
        if let Some(task) = self.repo.get_task(id).await? {
            if task.status == DownloadStatus::Completed {
                return Ok(());
            }
        }
        self.repo
            .update_task_status(id, DownloadStatus::Paused, None)
            .await
    }

    async fn resume(&self, id: Uuid) -> Result<()> {
        self.stop_and_await_job(id).await;
        let mut task = self
            .repo
            .get_task(id)
            .await?
            .ok_or(CoreError::NotFound(id))?;
        if task.status == DownloadStatus::Completed {
            return Ok(());
        }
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

    async fn refresh_download_url(
        &self,
        id: Uuid,
        new_url: String,
        new_headers: Option<HashMap<String, String>>,
    ) -> Result<()> {
        self.stop_and_await_job(id).await;
        let mut task = self
            .repo
            .get_task(id)
            .await?
            .ok_or(CoreError::NotFound(id))?;
        if !matches!(task.status, DownloadStatus::Paused | DownloadStatus::Failed) {
            return Err(CoreError::Protocol(
                "Only paused or failed downloads can refresh URL".into(),
            ));
        }

        if let Some(hdrs) = new_headers {
            for (k, v) in hdrs {
                task.headers.insert(k, v);
            }
        }
        let meta = self.http_client.probe(&new_url, &task.headers).await?;
        self.repo
            .update_task_url(
                id,
                &meta.final_url,
                &task.headers,
                meta.etag,
                meta.last_modified,
            )
            .await
    }

    async fn update_task_checksum(&self, id: Uuid, checksum: Option<ChecksumSpec>) -> Result<()> {
        self.repo.update_task_checksum(id, checksum).await
    }

    async fn cancel(&self, id: Uuid, delete_file: bool) -> Result<()> {
        self.stop_and_await_job(id).await;
        if delete_file {
            if let Some(task) = self.repo.get_task(id).await? {
                let _ = tokio::fs::remove_file(&task.target_path).await;
                let _ = tokio::fs::remove_file(part_file_path(&task.target_path)).await;
                let _ = tokio::fs::remove_dir_all(hls_temp_dir(&task.target_path)).await;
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

fn build_initial_segments(
    content_length: Option<u64>,
    accepts_ranges: bool,
    max_conn: u8,
) -> Vec<SegmentState> {
    match (content_length, accepts_ranges) {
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
    }
}

async fn execute_download(
    task: DownloadTask,
    repo: Arc<dyn StorageRepo>,
    http: Arc<HttpClient>,
    limiter: Arc<SpeedLimiter>,
    job: Arc<LiveJobState>,
) -> Result<()> {
    let temp_path = part_file_path(&task.target_path);
    if is_hls_url_or_mime(&task.url, None) {
        return execute_hls_job(&task, &temp_path, &repo, &http, &limiter, &job).await;
    }

    let writer = Arc::new(ChunkWriter::open(&temp_path, task.total_bytes)?);
    let worker = Arc::new(SegmentWorker::new(
        http,
        Arc::clone(&writer),
        limiter,
        RetryPolicy::default(),
    ));
    let ticker = spawn_throttled_repo_sync(task.id, Arc::clone(&job), Arc::clone(&repo));
    let run_res = run_segment_pool(&task, &worker, &job).await;
    ticker.abort();

    run_res?;
    finalize_download_file(&task, &temp_path, &writer, &repo, &job).await
}

async fn execute_hls_job(
    task: &DownloadTask,
    temp_path: &Path,
    repo: &Arc<dyn StorageRepo>,
    http: &Arc<HttpClient>,
    limiter: &Arc<SpeedLimiter>,
    job: &Arc<LiveJobState>,
) -> Result<()> {
    let counter = job
        .slots
        .read()
        .ok()
        .and_then(|s| s.first().map(|slot| Arc::clone(&slot.downloaded_bytes)))
        .unwrap_or_else(|| Arc::new(AtomicU64::new(0)));
    download_hls_stream(
        http,
        &task.url,
        &task.headers,
        temp_path,
        limiter,
        &counter,
        &job.cancel_flag,
    )
    .await?;
    atomic_rename_part(temp_path, &task.target_path).await?;
    repo.update_task_status(task.id, DownloadStatus::Completed, None)
        .await
}

fn ensure_mp4_extension(name: &str) -> String {
    if let Some(stem) = name.strip_suffix(".m3u8").or_else(|| name.strip_suffix(".M3U8")) {
        format!("{stem}.mp4")
    } else if !name.to_ascii_lowercase().ends_with(".mp4") {
        format!("{name}.mp4")
    } else {
        name.to_string()
    }
}

async fn run_segment_pool(
    task: &DownloadTask,
    worker: &Arc<SegmentWorker>,
    job: &Arc<LiveJobState>,
) -> Result<()> {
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
            spawn_slot_worker(&mut join_set, Arc::clone(worker), task, &slot, job, unbounded);
        }
    }

    let mut next_id = task.segments.len() as u8;
    while let Some(joined) = join_set.join_next().await {
        let worker_res = joined.map_err(|e| CoreError::Protocol(e.to_string()))?;
        worker_res?;

        if !unbounded && task.supports_range && !job.cancel_flag.load(Ordering::Relaxed) {
            let stolen_slot = job.slots.write().ok().and_then(|mut slots| {
                let state = segmenter.try_steal_work(&slots, next_id)?;
                next_id = next_id.saturating_add(1);
                let new_slot = ActiveSegmentSlot::from_state(&state);
                slots.push(new_slot.clone());
                Some(new_slot)
            });
            if let Some(new_slot) = stolen_slot {
                spawn_slot_worker(&mut join_set, Arc::clone(worker), task, &new_slot, job, false);
            }
        }
    }
    Ok(())
}

async fn finalize_download_file(
    task: &DownloadTask,
    temp_path: &Path,
    writer: &Arc<ChunkWriter>,
    repo: &Arc<dyn StorageRepo>,
    job: &Arc<LiveJobState>,
) -> Result<()> {
    writer.flush_async().await?;
    sync_progress_to_repo(task.id, job, repo).await;

    if let Some(ref spec) = task.checksum {
        repo.update_task_status(task.id, DownloadStatus::Verifying, None)
            .await?;
        verify_file_checksum(temp_path, spec).await?;
    }

    atomic_rename_part(temp_path, &task.target_path).await?;
    repo.update_task_status(task.id, DownloadStatus::Completed, None)
        .await
}

async fn atomic_rename_part(temp_path: &Path, target_path: &Path) -> Result<()> {
    if tokio::fs::try_exists(target_path).await.unwrap_or(false) {
        let _ = tokio::fs::remove_file(target_path).await;
    }
    tokio::fs::rename(temp_path, target_path).await?;
    Ok(())
}

fn spawn_throttled_repo_sync(
    id: Uuid,
    job: Arc<LiveJobState>,
    repo: Arc<dyn StorageRepo>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_millis(1500));
        interval.tick().await;
        while !job.cancel_flag.load(Ordering::Relaxed) {
            interval.tick().await;
            sync_progress_to_repo(id, &job, &repo).await;
        }
    })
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

async fn sync_progress_to_repo(id: Uuid, job: &Arc<LiveJobState>, repo: &Arc<dyn StorageRepo>) {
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
