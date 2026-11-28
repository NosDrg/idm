use egui::{Context, Window};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSettings {
    pub default_download_dir: PathBuf,
    pub max_connections_per_task: u8,
    pub max_concurrent_tasks: usize,
    pub global_speed_limit_kbps: Option<u64>,
    pub monitor_clipboard: bool,
    pub enable_notifications: bool,
    #[serde(default)]
    pub ffmpeg_path: Option<String>,
    #[serde(default = "default_true")]
    pub auto_categorize: bool,
    #[serde(default)]
    pub start_with_windows: bool,
}

impl Default for AppSettings {
    fn default() -> Self {
        let dir = std::env::var_os("USERPROFILE")
            .map(PathBuf::from)
            .map(|p| p.join("Downloads"))
            .unwrap_or_else(|| PathBuf::from("."));
        Self {
            default_download_dir: dir,
            max_connections_per_task: 8,
            max_concurrent_tasks: 4,
            global_speed_limit_kbps: None,
            monitor_clipboard: true,
            enable_notifications: true,
            ffmpeg_path: None,
            auto_categorize: true,
            start_with_windows: false,
        }
    }
}

impl AppSettings {
    pub fn load_or_default(path: &Path) -> Self {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save_to_disk(&self, path: &Path) {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = std::fs::write(path, json);
        }
    }
}

pub struct SettingsModal {
    pub is_open: bool,
    pub draft: AppSettings,
    pub dir_input: String,
    pub speed_input_kbps: u64,
    pub ffmpeg_input: String,
}

impl SettingsModal {
    pub fn new(initial: AppSettings) -> Self {
        let dir_input = initial.default_download_dir.to_string_lossy().to_string();
        let speed_input_kbps = initial.global_speed_limit_kbps.unwrap_or(0);
        let ffmpeg_input = initial.ffmpeg_path.clone().unwrap_or_default();
        Self {
            is_open: false,
            draft: initial,
            dir_input,
            speed_input_kbps,
            ffmpeg_input,
        }
    }

    pub fn show(&mut self, ctx: &Context) -> Option<AppSettings> {
        if !self.is_open {
            return None;
        }
        let mut applied = None;
        let mut open_flag = self.is_open;

        Window::new("IDM Engine Settings")
            .open(&mut open_flag)
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                ui.label("Default Download Directory:");
                ui.text_edit_singleline(&mut self.dir_input);
                ui.add_space(6.0);

                ui.label("FFmpeg Binary Path (blank = auto-detect):");
                ui.text_edit_singleline(&mut self.ffmpeg_input);
                ui.add_space(6.0);

                ui.add(
                    egui::Slider::new(&mut self.draft.max_connections_per_task, 1..=32)
                        .text("Max Segments per File"),
                );
                ui.add(
                    egui::Slider::new(&mut self.draft.max_concurrent_tasks, 1..=16)
                        .text("Max Concurrent Downloads"),
                );
                ui.add(
                    egui::Slider::new(&mut self.speed_input_kbps, 0..=100_000)
                        .text("Speed Limit (KB/s, 0 = Unlimited)"),
                );
                ui.checkbox(
                    &mut self.draft.auto_categorize,
                    "Auto-categorize downloads into subfolders (Compressed, Programs, Video, etc.)",
                );
                ui.checkbox(&mut self.draft.monitor_clipboard, "Auto-capture URLs from Clipboard");
                ui.checkbox(
                    &mut self.draft.enable_notifications,
                    "Enable Windows Toast Notifications",
                );
                ui.checkbox(
                    &mut self.draft.start_with_windows,
                    "Start with Windows (System Tray)",
                );
                ui.add_space(10.0);

                if ui.button("Apply & Save").clicked() {
                    self.draft.default_download_dir = PathBuf::from(self.dir_input.trim());
                    self.draft.global_speed_limit_kbps = if self.speed_input_kbps == 0 {
                        None
                    } else {
                        Some(self.speed_input_kbps)
                    };
                    let trimmed_ffmpeg = self.ffmpeg_input.trim();
                    self.draft.ffmpeg_path = if trimmed_ffmpeg.is_empty() {
                        None
                    } else {
                        Some(trimmed_ffmpeg.to_string())
                    };
                    applied = Some(self.draft.clone());
                }
            });

        self.is_open = open_flag && applied.is_none();
        applied
    }
}
