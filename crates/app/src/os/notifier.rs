use crate::ui::download_table::format_bytes;
use std::os::windows::process::CommandExt;
use std::path::Path;
use winrt_notification::{Duration as ToastDuration, Toast};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum QueueCompletionAction {
    #[default]
    DoNothing,
    Sleep,
    Shutdown,
}

impl QueueCompletionAction {
    pub fn label(self) -> &'static str {
        match self {
            Self::DoNothing => "Do Nothing",
            Self::Sleep => "Sleep",
            Self::Shutdown => "Shutdown",
        }
    }
}

pub fn expand_post_download_command(template: &str, file_path: &Path, file_name: &str) -> String {
    let full = file_path.to_string_lossy();
    template
        .replace("{file_path}", &full)
        .replace("{file_name}", file_name)
}

pub fn spawn_post_download_hook(template: &str, file_path: &Path, file_name: &str) {
    let trimmed = template.trim();
    if trimmed.is_empty() {
        return;
    }
    let cmd_str = expand_post_download_command(trimmed, file_path, file_name);
    tokio::spawn(async move {
        let _ = tokio::process::Command::new("cmd.exe")
            .args(["/C", &cmd_str])
            .creation_flags(CREATE_NO_WINDOW)
            .status()
            .await;
    });
}

pub fn execute_queue_completion_action(action: QueueCompletionAction) {
    match action {
        QueueCompletionAction::DoNothing => {}
        QueueCompletionAction::Sleep => {
            let _ = std::process::Command::new("rundll32.exe")
                .args(["powrprof.dll,SetSuspendState", "0,1,0"])
                .creation_flags(CREATE_NO_WINDOW)
                .spawn();
        }
        QueueCompletionAction::Shutdown => {
            let _ = std::process::Command::new("shutdown.exe")
                .args(["/s", "/t", "5"])
                .creation_flags(CREATE_NO_WINDOW)
                .spawn();
        }
    }
}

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_post_download_hook_argument_substitution() {
        let tpl = "7z.exe x \"{file_path}\" -o\"C:\\Extracted\\{file_name}\"";
        let path = Path::new(r"C:\Downloads\Compressed\bundle.zip");
        let expanded = expand_post_download_command(tpl, path, "bundle.zip");
        assert_eq!(
            expanded,
            r#"7z.exe x "C:\Downloads\Compressed\bundle.zip" -o"C:\Extracted\bundle.zip""#
        );
    }
}
