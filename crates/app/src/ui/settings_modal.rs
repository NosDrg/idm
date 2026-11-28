use egui::{Context, Window};
use std::path::PathBuf;

#[derive(Debug, Clone)]
pub struct AppSettings {
    pub default_download_dir: PathBuf,
    pub max_connections_per_task: u8,
    pub max_concurrent_tasks: usize,
    pub global_speed_limit_kbps: Option<u64>,
    pub monitor_clipboard: bool,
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
        }
    }
}

pub struct SettingsModal {
    pub is_open: bool,
    pub draft: AppSettings,
    pub dir_input: String,
    pub speed_input_kbps: u64,
}

impl SettingsModal {
    pub fn new(initial: AppSettings) -> Self {
        let dir_input = initial.default_download_dir.to_string_lossy().to_string();
        let speed_input_kbps = initial.global_speed_limit_kbps.unwrap_or(0);
        Self {
            is_open: false,
            draft: initial,
            dir_input,
            speed_input_kbps,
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
                ui.checkbox(&mut self.draft.monitor_clipboard, "Auto-capture URLs from Clipboard");
                ui.add_space(10.0);

                if ui.button("Apply & Save").clicked() {
                    self.draft.default_download_dir = PathBuf::from(self.dir_input.trim());
                    self.draft.global_speed_limit_kbps = if self.speed_input_kbps == 0 {
                        None
                    } else {
                        Some(self.speed_input_kbps)
                    };
                    applied = Some(self.draft.clone());
                }
            });

        self.is_open = open_flag && applied.is_none();
        applied
    }
}
