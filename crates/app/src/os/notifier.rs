use crate::ui::download_table::format_bytes;
use winrt_notification::{Duration as ToastDuration, Toast};

pub fn notify_download_completed(filename: &str, size_bytes: u64, avg_speed_bps: u64) {
    let title = format!("Download Complete: {filename}");
    let body = format!(
        "Size: {} • Avg Speed: {}/s",
        format_bytes(size_bytes),
        format_bytes(avg_speed_bps)
    );
    spawn_toast(title, body);
}

pub fn notify_download_failed(filename: &str, reason: &str) {
    let title = format!("Download Failed: {filename}");
    let concise: String = reason.chars().take(120).collect();
    spawn_toast(title, concise);
}

fn spawn_toast(title: String, body: String) {
    std::thread::spawn(move || {
        let res = Toast::new(Toast::POWERSHELL_APP_ID)
            .title(&title)
            .text1(&body)
            .duration(ToastDuration::Short)
            .show();
        if let Err(err) = res {
            tracing::warn!("Windows Toast notification suppressed or rejected: {err:?}");
        }
    });
}
