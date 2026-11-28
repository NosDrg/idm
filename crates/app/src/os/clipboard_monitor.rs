use arboard::Clipboard;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc::Sender;

const DOWNLOADABLE_EXTS: &[&str] = &[
    ".zip", ".rar", ".7z", ".exe", ".msi", ".iso", ".mp4", ".mkv", ".webm", ".mp3", ".flac",
    ".pdf", ".tar.gz", ".m3u8",
];

pub struct ClipboardMonitor {
    pub enabled: Arc<AtomicBool>,
}

impl ClipboardMonitor {
    pub fn new(enabled: Arc<AtomicBool>) -> Self {
        Self { enabled }
    }

    pub async fn run(&self, url_tx: Sender<String>) {
        let mut last_seen = String::new();
        loop {
            tokio::time::sleep(Duration::from_millis(800)).await;
            if !self.enabled.load(Ordering::Relaxed) {
                continue;
            }
            let text_opt = Clipboard::new().ok().and_then(|mut cb| cb.get_text().ok());
            let Some(raw) = text_opt else {
                continue;
            };
            let candidate = raw.trim().to_string();
            if candidate != last_seen && is_downloadable_url(&candidate) {
                last_seen = candidate.clone();
                let _ = url_tx.send(candidate).await;
            }
        }
    }
}

pub fn is_downloadable_url(text: &str) -> bool {
    if !(text.starts_with("http://") || text.starts_with("https://")) {
        return false;
    }
    if text.chars().any(char::is_whitespace) {
        return false;
    }
    let path_part = text.split('?').next().unwrap_or(text).to_ascii_lowercase();
    DOWNLOADABLE_EXTS.iter().any(|ext| path_part.ends_with(ext))
}
