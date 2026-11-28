use egui::{Color32, ProgressBar, RichText, Ui};
use idm_core::models::{DownloadStatus, DownloadTask};
use std::path::PathBuf;
use uuid::Uuid;

pub enum TableAction {
    Pause(Uuid),
    Resume(Uuid),
    RefreshLink {
        id: Uuid,
        current_url: String,
        current_sha256: String,
    },
    Cancel(Uuid),
    Inspect(Uuid),
    OpenFolder(PathBuf),
}

pub fn render_download_table(ui: &mut Ui, tasks: &[DownloadTask]) -> Option<TableAction> {
    let mut action = None;
    egui::ScrollArea::vertical().show(ui, |ui| {
        egui::Grid::new("downloads_grid")
            .striped(true)
            .min_col_width(75.0)
            .spacing([12.0, 8.0])
            .show(ui, |ui| {
                ui.strong("File Name");
                ui.strong("Status");
                ui.strong("Integrity");
                ui.strong("Size");
                ui.strong("Progress");
                ui.strong("Connections");
                ui.strong("Actions");
                ui.end_row();

                for task in tasks {
                    if let Some(act) = render_task_row(ui, task) {
                        action = Some(act);
                    }
                    ui.end_row();
                }
            });
    });
    action
}

fn render_task_row(ui: &mut Ui, task: &DownloadTask) -> Option<TableAction> {
    let mut action = None;
    ui.label(&task.filename);
    ui.label(format!("{:?}", task.status));
    render_checksum_badge(ui, task);

    let size_text = match task.total_bytes {
        Some(total) => format!("{} / {}", format_bytes(task.downloaded_bytes), format_bytes(total)),
        None => format_bytes(task.downloaded_bytes),
    };
    ui.label(size_text);

    let fraction = match task.total_bytes {
        Some(total) if total > 0 => (task.downloaded_bytes as f32 / total as f32).clamp(0.0, 1.0),
        _ if task.status == DownloadStatus::Completed => 1.0,
        _ => 0.0,
    };
    ui.add(ProgressBar::new(fraction).show_percentage());
    ui.label(format!("{}", task.segments.len()));

    ui.horizontal(|ui| {
        if task.status == DownloadStatus::Downloading && ui.button("Pause").clicked() {
            action = Some(TableAction::Pause(task.id));
        } else if matches!(task.status, DownloadStatus::Paused | DownloadStatus::Failed) {
            if ui.button("Resume").clicked() {
                action = Some(TableAction::Resume(task.id));
            }
            if ui.button("Refresh Link").clicked() {
                let sha = task
                    .checksum
                    .as_ref()
                    .map(|c| c.expected_hex.clone())
                    .unwrap_or_default();
                action = Some(TableAction::RefreshLink {
                    id: task.id,
                    current_url: task.url.clone(),
                    current_sha256: sha,
                });
            }
        } else if task.status == DownloadStatus::Completed && ui.button("Open Folder").clicked() {
            action = Some(TableAction::OpenFolder(task.target_path.clone()));
        }
        if ui.button("Segments").clicked() {
            action = Some(TableAction::Inspect(task.id));
        }
        if ui.button("Remove").clicked() {
            action = Some(TableAction::Cancel(task.id));
        }
    });
    action
}

fn render_checksum_badge(ui: &mut Ui, task: &DownloadTask) {
    let is_mismatch = task
        .error_message
        .as_deref()
        .map(|m| m.to_ascii_lowercase().contains("checksum mismatch"))
        .unwrap_or(false);
    if is_mismatch {
        ui.label(RichText::new("Checksum Mismatch").color(Color32::from_rgb(239, 68, 68)).strong());
    } else if task.status == DownloadStatus::Completed && task.checksum.is_some() {
        ui.label(RichText::new("Verified").color(Color32::from_rgb(34, 197, 94)).strong());
    } else if task.checksum.is_some() {
        ui.label(RichText::new("SHA-256 Set").color(Color32::from_rgb(148, 163, 184)));
    } else {
        ui.label("-");
    }
}

pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.2} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}
