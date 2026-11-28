use crate::error::Result;
use crate::models::{DownloadRequest, DownloadStatus};
use crate::queue::priority_queue::PriorityQueue;
use crate::traits::Downloader;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use uuid::Uuid;

#[derive(Debug, Clone)]
pub struct ScheduleConfig {
    pub max_concurrent_downloads: usize,
    pub start_after_epoch_ms: Option<i64>,
    pub stop_at_epoch_ms: Option<i64>,
}

impl Default for ScheduleConfig {
    fn default() -> Self {
        Self {
            max_concurrent_downloads: 4,
            start_after_epoch_ms: None,
            stop_at_epoch_ms: None,
        }
    }
}

pub struct QueueScheduler {
    pub downloader: Arc<dyn Downloader>,
    pub config: Arc<Mutex<ScheduleConfig>>,
    pub queue: Arc<Mutex<PriorityQueue>>,
    pub pending_requests: Arc<Mutex<HashMap<Uuid, DownloadRequest>>>,
    pub shutdown: Arc<AtomicBool>,
}

impl QueueScheduler {
    pub fn new(downloader: Arc<dyn Downloader>, config: ScheduleConfig) -> Self {
        Self {
            downloader,
            config: Arc::new(Mutex::new(config)),
            queue: Arc::new(Mutex::new(PriorityQueue::new())),
            pending_requests: Arc::new(Mutex::new(HashMap::new())),
            shutdown: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn schedule_request(&self, req: DownloadRequest) -> Uuid {
        let ticket_id = Uuid::new_v4();
        let priority = req.priority;
        if let Ok(mut pending) = self.pending_requests.lock() {
            pending.insert(ticket_id, req);
        }
        if let Ok(mut q) = self.queue.lock() {
            q.push(ticket_id, priority);
        }
        ticket_id
    }

    pub fn schedule_existing(&self, task_id: Uuid, priority: i32) {
        if let Ok(mut q) = self.queue.lock() {
            q.push(task_id, priority);
        }
    }

    pub fn stop(&self) {
        self.shutdown.store(true, Ordering::Release);
    }

    pub async fn run_loop(&self) -> Result<()> {
        while !self.shutdown.load(Ordering::Acquire) {
            self.tick().await?;
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        Ok(())
    }

    pub async fn tick(&self) -> Result<()> {
        let cfg = self
            .config
            .lock()
            .map(|c| c.clone())
            .unwrap_or_default();
        let now = now_epoch_ms();

        if let Some(stop_at) = cfg.stop_at_epoch_ms {
            if now >= stop_at {
                self.pause_active_tasks().await?;
                return Ok(());
            }
        }
        if let Some(start_after) = cfg.start_after_epoch_ms {
            if now < start_after {
                return Ok(());
            }
        }

        let tasks = self.downloader.list_all().await?;
        let active_count = tasks
            .iter()
            .filter(|t| matches!(t.status, DownloadStatus::Downloading | DownloadStatus::Connecting))
            .count();

        if active_count >= cfg.max_concurrent_downloads {
            return Ok(());
        }

        let slots = cfg.max_concurrent_downloads - active_count;
        for _ in 0..slots {
            let Some(next_id) = self.pop_next() else {
                break;
            };
            let req_opt = self
                .pending_requests
                .lock()
                .ok()
                .and_then(|mut map| map.remove(&next_id));
            if let Some(req) = req_opt {
                let _ = self.downloader.enqueue(req).await;
            } else {
                let _ = self.downloader.resume(next_id).await;
            }
        }
        Ok(())
    }

    fn pop_next(&self) -> Option<Uuid> {
        self.queue.lock().ok()?.pop()
    }

    async fn pause_active_tasks(&self) -> Result<()> {
        let tasks = self.downloader.list_all().await?;
        for t in tasks {
            if t.status == DownloadStatus::Downloading {
                let _ = self.downloader.pause(t.id).await;
                self.schedule_existing(t.id, t.priority);
            }
        }
        Ok(())
    }
}

fn now_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}
