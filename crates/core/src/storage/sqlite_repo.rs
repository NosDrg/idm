use crate::error::{CoreError, Result};
use crate::models::{ChecksumSpec, DownloadStatus, DownloadTask, SegmentState};
use crate::traits::StorageRepo;
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use uuid::Uuid;

pub struct SqliteRepo {
    pub conn: Mutex<Connection>,
}

impl SqliteRepo {
    pub fn open(db_path: &Path) -> Result<Self> {
        if let Some(parent) = db_path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let conn = Connection::open(db_path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        let repo = Self {
            conn: Mutex::new(conn),
        };
        repo.init_schema()?;
        Ok(repo)
    }

    pub fn init_schema(&self) -> Result<()> {
        let guard = self.lock_conn()?;
        guard.execute_batch(
            "CREATE TABLE IF NOT EXISTS download_tasks (
                id TEXT PRIMARY KEY,
                url TEXT NOT NULL,
                filename TEXT NOT NULL,
                target_path TEXT NOT NULL,
                total_bytes INTEGER,
                downloaded_bytes INTEGER NOT NULL,
                status TEXT NOT NULL,
                etag TEXT,
                last_modified TEXT,
                supports_range INTEGER NOT NULL,
                max_connections INTEGER NOT NULL,
                headers_json TEXT NOT NULL,
                segments_json TEXT NOT NULL,
                checksum_json TEXT,
                priority INTEGER NOT NULL,
                created_at_epoch_ms INTEGER NOT NULL,
                error_message TEXT
            );",
        )?;
        Ok(())
    }

    fn lock_conn(&self) -> Result<std::sync::MutexGuard<'_, Connection>> {
        self.conn
            .lock()
            .map_err(|_| CoreError::Protocol("SQLite mutex poisoned".into()))
    }
}

#[async_trait::async_trait]
impl StorageRepo for SqliteRepo {
    async fn insert_task(&self, task: &DownloadTask) -> Result<()> {
        let status_json = serde_json::to_string(&task.status)?;
        let headers_json = serde_json::to_string(&task.headers)?;
        let segments_json = serde_json::to_string(&task.segments)?;
        let checksum_json = task
            .checksum
            .as_ref()
            .map(serde_json::to_string)
            .transpose()?;
        let guard = self.lock_conn()?;
        guard.execute(
            "INSERT OR REPLACE INTO download_tasks (
                id, url, filename, target_path, total_bytes, downloaded_bytes,
                status, etag, last_modified, supports_range, max_connections,
                headers_json, segments_json, checksum_json, priority,
                created_at_epoch_ms, error_message
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)",
            params![
                task.id.to_string(),
                task.url,
                task.filename,
                task.target_path.to_string_lossy().to_string(),
                task.total_bytes.map(|v| v as i64),
                task.downloaded_bytes as i64,
                status_json,
                task.etag,
                task.last_modified,
                i32::from(task.supports_range),
                i32::from(task.max_connections),
                headers_json,
                segments_json,
                checksum_json,
                task.priority,
                task.created_at_epoch_ms,
                task.error_message,
            ],
        )?;
        Ok(())
    }

    async fn update_task_status(
        &self,
        id: Uuid,
        status: DownloadStatus,
        err: Option<String>,
    ) -> Result<()> {
        let status_json = serde_json::to_string(&status)?;
        let guard = self.lock_conn()?;
        guard.execute(
            "UPDATE download_tasks SET status = ?1, error_message = ?2 WHERE id = ?3",
            params![status_json, err, id.to_string()],
        )?;
        Ok(())
    }

    async fn update_task_url(
        &self,
        id: Uuid,
        new_url: &str,
        new_headers: &HashMap<String, String>,
        etag: Option<String>,
        last_modified: Option<String>,
    ) -> Result<()> {
        let headers_json = serde_json::to_string(new_headers)?;
        let guard = self.lock_conn()?;
        guard.execute(
            "UPDATE download_tasks SET url = ?1, headers_json = ?2, etag = ?3, last_modified = ?4, error_message = NULL WHERE id = ?5",
            params![new_url, headers_json, etag, last_modified, id.to_string()],
        )?;
        Ok(())
    }

    async fn update_task_checksum(&self, id: Uuid, checksum: Option<ChecksumSpec>) -> Result<()> {
        let checksum_json = checksum.as_ref().map(serde_json::to_string).transpose()?;
        let guard = self.lock_conn()?;
        guard.execute(
            "UPDATE download_tasks SET checksum_json = ?1 WHERE id = ?2",
            params![checksum_json, id.to_string()],
        )?;
        Ok(())
    }

    async fn update_segments(
        &self,
        id: Uuid,
        segments: &[SegmentState],
        downloaded_bytes: u64,
    ) -> Result<()> {
        let segments_json = serde_json::to_string(segments)?;
        let guard = self.lock_conn()?;
        guard.execute(
            "UPDATE download_tasks SET segments_json = ?1, downloaded_bytes = ?2 WHERE id = ?3",
            params![segments_json, downloaded_bytes as i64, id.to_string()],
        )?;
        Ok(())
    }

    async fn get_task(&self, id: Uuid) -> Result<Option<DownloadTask>> {
        let guard = self.lock_conn()?;
        let mut stmt = guard.prepare("SELECT * FROM download_tasks WHERE id = ?1")?;
        let task = stmt
            .query_row(params![id.to_string()], row_to_task)
            .optional()?;
        Ok(task)
    }

    async fn list_tasks(&self) -> Result<Vec<DownloadTask>> {
        let guard = self.lock_conn()?;
        let mut stmt =
            guard.prepare("SELECT * FROM download_tasks ORDER BY created_at_epoch_ms DESC")?;
        let rows = stmt.query_map([], row_to_task)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    async fn delete_task(&self, id: Uuid) -> Result<()> {
        let guard = self.lock_conn()?;
        guard.execute(
            "DELETE FROM download_tasks WHERE id = ?1",
            params![id.to_string()],
        )?;
        Ok(())
    }
}

fn row_to_task(row: &rusqlite::Row<'_>) -> rusqlite::Result<DownloadTask> {
    let id_str: String = row.get("id")?;
    let target_str: String = row.get("target_path")?;
    let total_i64: Option<i64> = row.get("total_bytes")?;
    let dl_i64: i64 = row.get("downloaded_bytes")?;
    let status_json: String = row.get("status")?;
    let supports_i32: i32 = row.get("supports_range")?;
    let max_conn_i32: i32 = row.get("max_connections")?;
    let headers_json: String = row.get("headers_json")?;
    let segments_json: String = row.get("segments_json")?;
    let checksum_json: Option<String> = row.get("checksum_json")?;

    Ok(DownloadTask {
        id: Uuid::parse_str(&id_str).unwrap_or_default(),
        url: row.get("url")?,
        filename: row.get("filename")?,
        target_path: PathBuf::from(target_str),
        total_bytes: total_i64.map(|v| v as u64),
        downloaded_bytes: dl_i64.max(0) as u64,
        status: serde_json::from_str(&status_json).unwrap_or(DownloadStatus::Failed),
        etag: row.get("etag")?,
        last_modified: row.get("last_modified")?,
        supports_range: supports_i32 != 0,
        max_connections: max_conn_i32.clamp(1, 32) as u8,
        headers: serde_json::from_str(&headers_json).unwrap_or_default(),
        segments: serde_json::from_str(&segments_json).unwrap_or_default(),
        checksum: checksum_json.and_then(|s| serde_json::from_str(&s).ok()),
        priority: row.get("priority")?,
        created_at_epoch_ms: row.get("created_at_epoch_ms")?,
        error_message: row.get("error_message")?,
    })
}
