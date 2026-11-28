use egui::{Context, Window};
use idm_core::models::ProxyConfig;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProxyMode {
    None,
    Http,
    Socks5,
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
    #[serde(default)]
    pub proxy: ProxyConfig,
    #[serde(default)]
    pub post_download_cmd: Option<String>,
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
            proxy: ProxyConfig::None,
            post_download_cmd: None,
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
    pub post_cmd_input: String,
    pub proxy_mode: ProxyMode,
    pub proxy_host: String,
    pub proxy_port: u16,
    pub proxy_user: String,
    pub proxy_pass: String,
}

impl SettingsModal {
    pub fn new(initial: AppSettings) -> Self {
        let dir_input = initial.default_download_dir.to_string_lossy().to_string();
        let speed_input_kbps = initial.global_speed_limit_kbps.unwrap_or(0);
        let ffmpeg_input = initial.ffmpeg_path.clone().unwrap_or_default();
        let post_cmd_input = initial.post_download_cmd.clone().unwrap_or_default();
        let (proxy_mode, proxy_host, proxy_port, proxy_user, proxy_pass) =
            unpack_proxy(&initial.proxy);

        Self {
            is_open: false,
            draft: initial,
            dir_input,
            speed_input_kbps,
            ffmpeg_input,
            post_cmd_input,
            proxy_mode,
            proxy_host,
            proxy_port,
            proxy_user,
            proxy_pass,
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
                ui.add_space(4.0);

                ui.label("FFmpeg Binary Path (blank = auto-detect):");
                ui.text_edit_singleline(&mut self.ffmpeg_input);
                ui.add_space(4.0);

                ui.label("Post-Download Command ({file_path}, {file_name}):");
                ui.text_edit_singleline(&mut self.post_cmd_input);
                ui.add_space(4.0);

                self.render_proxy_controls(ui);
                ui.add_space(4.0);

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
                    "Auto-categorize downloads into subfolders",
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
                ui.add_space(8.0);

                if ui.button("Apply & Save").clicked() {
                    self.apply_draft();
                    applied = Some(self.draft.clone());
                }
            });

        self.is_open = open_flag && applied.is_none();
        applied
    }

    fn render_proxy_controls(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label("Global Proxy:");
            ui.radio_value(&mut self.proxy_mode, ProxyMode::None, "None");
            ui.radio_value(&mut self.proxy_mode, ProxyMode::Http, "HTTP");
            ui.radio_value(&mut self.proxy_mode, ProxyMode::Socks5, "SOCKS5");
        });
        if self.proxy_mode != ProxyMode::None {
            ui.horizontal(|ui| {
                ui.label("Host:");
                ui.add(egui::TextEdit::singleline(&mut self.proxy_host).desired_width(140.0));
                ui.label("Port:");
                ui.add(egui::DragValue::new(&mut self.proxy_port).clamp_range(1..=65535));
            });
            ui.horizontal(|ui| {
                ui.label("User:");
                ui.add(egui::TextEdit::singleline(&mut self.proxy_user).desired_width(110.0));
                ui.label("Pass:");
                ui.add(
                    egui::TextEdit::singleline(&mut self.proxy_pass)
                        .password(true)
                        .desired_width(110.0),
                );
            });
        }
    }

    fn apply_draft(&mut self) {
        self.draft.default_download_dir = PathBuf::from(self.dir_input.trim());
        self.draft.global_speed_limit_kbps = if self.speed_input_kbps == 0 {
            None
        } else {
            Some(self.speed_input_kbps)
        };
        self.draft.ffmpeg_path = non_empty_opt(&self.ffmpeg_input);
        self.draft.post_download_cmd = non_empty_opt(&self.post_cmd_input);
        let user = non_empty_opt(&self.proxy_user);
        let pass = non_empty_opt(&self.proxy_pass);
        let host = self.proxy_host.trim().to_string();
        self.draft.proxy = match self.proxy_mode {
            ProxyMode::None => ProxyConfig::None,
            ProxyMode::Http => ProxyConfig::Http {
                host,
                port: self.proxy_port,
                username: user,
                password: pass,
            },
            ProxyMode::Socks5 => ProxyConfig::Socks5 {
                host,
                port: self.proxy_port,
                username: user,
                password: pass,
            },
        };
    }
}

fn non_empty_opt(raw: &str) -> Option<String> {
    let t = raw.trim();
    if t.is_empty() {
        None
    } else {
        Some(t.to_string())
    }
}

fn unpack_proxy(cfg: &ProxyConfig) -> (ProxyMode, String, u16, String, String) {
    match cfg {
        ProxyConfig::None => (ProxyMode::None, String::new(), 8080, String::new(), String::new()),
        ProxyConfig::Http {
            host,
            port,
            username,
            password,
        } => (
            ProxyMode::Http,
            host.clone(),
            *port,
            username.clone().unwrap_or_default(),
            password.clone().unwrap_or_default(),
        ),
        ProxyConfig::Socks5 {
            host,
            port,
            username,
            password,
        } => (
            ProxyMode::Socks5,
            host.clone(),
            *port,
            username.clone().unwrap_or_default(),
            password.clone().unwrap_or_default(),
        ),
    }
}
