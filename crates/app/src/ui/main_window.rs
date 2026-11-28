use crate::os::notifier::{
    execute_queue_completion_action, notify_download_completed, notify_download_failed,
    spawn_post_download_hook, QueueCompletionAction,
};
use crate::os::windows_registry_installer::set_start_with_windows;
use crate::ui::download_table::{render_download_table, TableAction};
use crate::ui::progress_dialog::{render_speed_sparkline, ProgressDialog, SPEED_HISTORY_CAP};
use crate::ui::settings_modal::{AppSettings, SettingsModal};
use crate::ui::tray::{SystemTrayManager, TrayEvent};
use idm_core::models::{
    ChecksumAlgo, ChecksumSpec, DownloadProgressSnapshot, DownloadRequest, DownloadStatus,
    DownloadTask, ProxyConfig,
};
use idm_core::protocol::http_client::{set_global_proxy_config, PROXY_OVERRIDE_HEADER};
use idm_core::storage::file_allocator::set_auto_categorize;
use idm_core::storage::muxer::set_custom_ffmpeg_path;
use idm_core::traits::Downloader;
use std::collections::{HashMap, VecDeque};
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::runtime::Handle;
use tokio::sync::mpsc::Receiver;
use uuid::Uuid;

pub struct IdmApp {
    pub downloader: Arc<dyn Downloader>,
    pub rt: Handle,
    pub url_input: String,
    pub add_modal_open: bool,
    pub add_sha256_input: String,
    pub add_proxy_override: String,
    pub queue_action: Arc<Mutex<QueueCompletionAction>>,
    pub post_cmd_shared: Arc<Mutex<Option<String>>>,
    pub settings: AppSettings,
    pub settings_path: PathBuf,
    pub settings_modal: SettingsModal,
    pub progress_dialog: ProgressDialog,
    pub inspected_id: Option<Uuid>,
    pub refresh_modal_task: Option<Uuid>,
    pub refresh_url_input: String,
    pub refresh_sha256_input: String,
    pub cached_tasks: Arc<Mutex<Vec<DownloadTask>>>,
    pub cached_snapshot: Arc<Mutex<Option<DownloadProgressSnapshot>>>,
    pub speed_history_mbs: VecDeque<f32>,
    pub last_speed_sample: Instant,
    pub last_total_bytes: u64,
    pub clipboard_enabled: Arc<AtomicBool>,
    pub notifications_enabled: Arc<AtomicBool>,
    pub ipc_show_window_flag: Arc<AtomicBool>,
    pub clipboard_rx: Receiver<String>,
    pub tray: Option<SystemTrayManager>,
    pub last_refresh: Instant,
    pub listener_spawned: bool,
    pub allow_exit: bool,
    pub hidden_to_tray: Arc<AtomicBool>,
}

impl IdmApp {
    pub fn new(
        downloader: Arc<dyn Downloader>,
        rt: Handle,
        clipboard_enabled: Arc<AtomicBool>,
        clipboard_rx: Receiver<String>,
        tray: Option<SystemTrayManager>,
        settings_path: PathBuf,
        ipc_show_window_flag: Arc<AtomicBool>,
    ) -> Self {
        let settings = AppSettings::load_or_default(&settings_path);
        clipboard_enabled.store(settings.monitor_clipboard, Ordering::Relaxed);
        downloader.set_global_speed_limit(settings.global_speed_limit_kbps.map(|k| k * 1024));
        set_custom_ffmpeg_path(settings.ffmpeg_path.as_ref().map(PathBuf::from));
        set_auto_categorize(settings.auto_categorize);
        set_global_proxy_config(settings.proxy.clone());
        let _ = set_start_with_windows(settings.start_with_windows);
        let notifications_enabled = Arc::new(AtomicBool::new(settings.enable_notifications));
        let post_cmd_shared = Arc::new(Mutex::new(settings.post_download_cmd.clone()));
        let start_hidden = std::env::args().any(|a| a == "--tray" || a == "--minimized");

        Self {
            downloader,
            rt,
            url_input: String::new(),
            add_modal_open: false,
            add_sha256_input: String::new(),
            add_proxy_override: String::new(),
            queue_action: Arc::new(Mutex::new(QueueCompletionAction::DoNothing)),
            post_cmd_shared,
            settings_modal: SettingsModal::new(settings.clone()),
            settings,
            settings_path,
            progress_dialog: ProgressDialog::new(),
            inspected_id: None,
            refresh_modal_task: None,
            refresh_url_input: String::new(),
            refresh_sha256_input: String::new(),
            cached_tasks: Arc::new(Mutex::new(Vec::new())),
            cached_snapshot: Arc::new(Mutex::new(None)),
            speed_history_mbs: VecDeque::from(vec![0.0; SPEED_HISTORY_CAP]),
            last_speed_sample: Instant::now(),
            last_total_bytes: 0,
            clipboard_enabled,
            notifications_enabled,
            ipc_show_window_flag,
            clipboard_rx,
            tray,
            last_refresh: Instant::now() - Duration::from_secs(5),
            listener_spawned: false,
            allow_exit: false,
            hidden_to_tray: Arc::new(AtomicBool::new(start_hidden)),
        }
    }

    fn ensure_state_listener(&mut self, ctx: &egui::Context) {
        if self.listener_spawned {
            return;
        }
        self.listener_spawned = true;
        spawn_external_event_watcher(
            &self.rt,
            ctx.clone(),
            Arc::clone(&self.downloader),
            Arc::clone(&self.cached_tasks),
            Arc::clone(&self.notifications_enabled),
            Arc::clone(&self.post_cmd_shared),
            Arc::clone(&self.queue_action),
        );
    }

    fn refresh_active_telemetry(&mut self) {
        if self.last_refresh.elapsed() < Duration::from_millis(80) {
            return;
        }
        self.last_refresh = Instant::now();
        let dl = Arc::clone(&self.downloader);
        let tasks_slot = Arc::clone(&self.cached_tasks);
        let snap_slot = Arc::clone(&self.cached_snapshot);
        let inspect_id = self.inspected_id;

        self.rt.spawn(async move {
            if let Ok(list) = dl.list_all().await {
                if let Ok(mut guard) = tasks_slot.lock() {
                    *guard = list;
                }
            }
            if let Some(id) = inspect_id {
                if let Ok(snap) = dl.snapshot(id).await {
                    if let Ok(mut guard) = snap_slot.lock() {
                        *guard = Some(snap);
                    }
                }
            }
        });
    }

    fn sample_aggregate_speed(&mut self, tasks: &[DownloadTask], has_active: bool) {
        let elapsed = self.last_speed_sample.elapsed().as_secs_f32();
        if elapsed < 1.0 {
            return;
        }
        self.last_speed_sample = Instant::now();
        let sum_dl: u64 = tasks.iter().map(|t| t.downloaded_bytes).sum();
        let speed_mbs = if !has_active || self.last_total_bytes == 0 || sum_dl < self.last_total_bytes {
            0.0
        } else {
            ((sum_dl - self.last_total_bytes) as f32) / (1024.0 * 1024.0 * elapsed)
        };
        self.last_total_bytes = sum_dl;
        if self.speed_history_mbs.len() >= SPEED_HISTORY_CAP {
            self.speed_history_mbs.pop_front();
        }
        self.speed_history_mbs.push_back(speed_mbs);
    }

    fn handle_table_action(&mut self, ctx: &egui::Context, action: TableAction) {
        let dl = Arc::clone(&self.downloader);
        let egui_ctx = ctx.clone();
        match action {
            TableAction::Pause(id) => {
                self.rt.spawn(async move {
                    let _ = dl.pause(id).await;
                    egui_ctx.request_repaint();
                });
            }
            TableAction::Resume(id) => {
                self.rt.spawn(async move {
                    let _ = dl.resume(id).await;
                    egui_ctx.request_repaint();
                });
            }
            TableAction::RefreshLink {
                id,
                current_url,
                current_sha256,
            } => {
                self.refresh_modal_task = Some(id);
                self.refresh_url_input = current_url;
                self.refresh_sha256_input = current_sha256;
                ctx.request_repaint();
            }
            TableAction::Cancel(id) => {
                self.rt.spawn(async move {
                    let _ = dl.cancel(id, false).await;
                    egui_ctx.request_repaint();
                });
            }
            TableAction::Inspect(id) => {
                self.inspected_id = Some(id);
                self.progress_dialog.open = true;
                ctx.request_repaint();
            }
            TableAction::OpenFolder(path) => {
                let select_arg = format!("/select,\"{}\"", path.to_string_lossy());
                let _ = std::process::Command::new("explorer.exe")
                    .raw_arg(select_arg)
                    .spawn();
            }
        }
    }

    fn restore_main_window(&self, ctx: &egui::Context) {
        self.hidden_to_tray.store(false, Ordering::Relaxed);
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        ctx.request_repaint();
    }

    fn poll_background_events(&mut self, ctx: &egui::Context) {
        if self.ipc_show_window_flag.swap(false, Ordering::AcqRel) {
            self.restore_main_window(ctx);
        }
        while let Ok(clip_url) = self.clipboard_rx.try_recv() {
            self.url_input = clip_url;
            ctx.request_repaint();
        }
        let Some(ref tray) = self.tray else {
            return;
        };
        if let Some(ev) = tray.poll_event() {
            let dl = Arc::clone(&self.downloader);
            let egui_ctx = ctx.clone();
            match ev {
                TrayEvent::ShowWindow => self.restore_main_window(ctx),
                TrayEvent::PauseAll => {
                    self.rt.spawn(async move {
                        if let Ok(tasks) = dl.list_all().await {
                            for t in tasks.into_iter().filter(|t| t.status == DownloadStatus::Downloading) {
                                let _ = dl.pause(t.id).await;
                            }
                            egui_ctx.request_repaint();
                        }
                    });
                }
                TrayEvent::ResumeAll => {
                    self.rt.spawn(async move {
                        if let Ok(tasks) = dl.list_all().await {
                            for t in tasks.into_iter().filter(|t| t.status == DownloadStatus::Paused) {
                                let _ = dl.resume(t.id).await;
                            }
                            egui_ctx.request_repaint();
                        }
                    });
                }
                TrayEvent::Quit => {
                    self.allow_exit = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        }
    }

    fn show_add_options_modal(&mut self, ctx: &egui::Context) {
        if !self.add_modal_open {
            return;
        }
        let mut open = self.add_modal_open;
        let mut trigger_enqueue = false;
        egui::Window::new("Download Options (Proxy & Checksum)")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                ui.label("URL:");
                ui.add(egui::TextEdit::singleline(&mut self.url_input).desired_width(400.0));
                ui.add_space(4.0);
                ui.label("Expected SHA-256 Hash (optional):");
                ui.add(egui::TextEdit::singleline(&mut self.add_sha256_input).desired_width(400.0));
                ui.add_space(4.0);
                ui.label("Proxy Override (e.g. socks5://127.0.0.1:1080 or http://host:8080):");
                ui.add(egui::TextEdit::singleline(&mut self.add_proxy_override).desired_width(400.0));
                ui.add_space(8.0);
                if ui.button("Start Download").clicked() && !self.url_input.trim().is_empty() {
                    trigger_enqueue = true;
                }
            });
        self.add_modal_open = open && !trigger_enqueue;
        if trigger_enqueue {
            self.enqueue_from_inputs(ctx);
        }
    }

    fn enqueue_from_inputs(&mut self, ctx: &egui::Context) {
        let mut headers = HashMap::new();
        if let Some(proxy_cfg) = parse_proxy_override_input(&self.add_proxy_override) {
            if let Ok(json) = serde_json::to_string(&proxy_cfg) {
                headers.insert(PROXY_OVERRIDE_HEADER.to_string(), json);
            }
        }
        let checksum = parse_sha256_spec(&self.add_sha256_input);
        let req = DownloadRequest {
            url: self.url_input.trim().to_string(),
            headers,
            target_dir: self.settings.default_download_dir.clone(),
            filename: None,
            max_connections: self.settings.max_connections_per_task,
            checksum,
            priority: 0,
        };
        self.url_input.clear();
        self.add_sha256_input.clear();
        self.add_proxy_override.clear();
        let dl = Arc::clone(&self.downloader);
        let egui_ctx = ctx.clone();
        self.rt.spawn(async move {
            let _ = dl.enqueue(req).await;
            egui_ctx.request_repaint();
        });
    }

    fn show_refresh_link_modal(&mut self, ctx: &egui::Context) {
        let Some(task_id) = self.refresh_modal_task else {
            return;
        };
        let mut open = true;
        let mut close_modal = false;
        egui::Window::new("Refresh Download Address & Checksum")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                ui.label("New Signed/Refreshed URL (retains .idm.part progress):");
                ui.add(egui::TextEdit::singleline(&mut self.refresh_url_input).desired_width(420.0));
                ui.add_space(4.0);
                ui.label("Expected SHA-256 Checksum (optional):");
                ui.add(egui::TextEdit::singleline(&mut self.refresh_sha256_input).desired_width(420.0));
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.button("Update & Resume").clicked() && !self.refresh_url_input.trim().is_empty() {
                        let new_url = self.refresh_url_input.trim().to_string();
                        let new_spec = parse_sha256_spec(&self.refresh_sha256_input);
                        let dl = Arc::clone(&self.downloader);
                        let egui_ctx = ctx.clone();
                        self.rt.spawn(async move {
                            let _ = dl.update_task_checksum(task_id, new_spec).await;
                            if dl.refresh_download_url(task_id, new_url, None).await.is_ok() {
                                let _ = dl.resume(task_id).await;
                            }
                            egui_ctx.request_repaint();
                        });
                        close_modal = true;
                    }
                    if ui.button("Cancel").clicked() {
                        close_modal = true;
                    }
                });
            });
        if !open || close_modal {
            self.refresh_modal_task = None;
        }
    }
}

impl eframe::App for IdmApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.ensure_state_listener(ctx);
        self.poll_background_events(ctx);

        if ctx.input(|i| i.viewport().close_requested()) && !self.allow_exit {
            self.hidden_to_tray.store(true, Ordering::Relaxed);
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        }

        let tasks = self
            .cached_tasks
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        let has_active = tasks.iter().any(|t| {
            matches!(
                t.status,
                DownloadStatus::Connecting | DownloadStatus::Downloading | DownloadStatus::Verifying
            )
        });
        let is_minimized = ctx.input(|i| i.viewport().minimized.unwrap_or(false))
            || self.hidden_to_tray.load(Ordering::Relaxed);

        if has_active && !is_minimized {
            self.refresh_active_telemetry();
        }
        if !is_minimized {
            self.sample_aggregate_speed(&tasks, has_active);
        }

        render_toolbar(self, ctx);
        egui::TopBottomPanel::bottom("speed_sparkline_panel").show(ctx, |ui| {
            render_speed_sparkline(ui, &self.speed_history_mbs, 56.0);
        });
        egui::CentralPanel::default().show(ctx, |ui| {
            if let Some(action) = render_download_table(ui, &tasks) {
                self.handle_table_action(ctx, action);
            }
        });

        self.show_add_options_modal(ctx);
        self.show_refresh_link_modal(ctx);

        if let Some(new_settings) = self.settings_modal.show(ctx) {
            self.clipboard_enabled
                .store(new_settings.monitor_clipboard, Ordering::Relaxed);
            self.notifications_enabled
                .store(new_settings.enable_notifications, Ordering::Relaxed);
            self.downloader
                .set_global_speed_limit(new_settings.global_speed_limit_kbps.map(|k| k * 1024));
            set_custom_ffmpeg_path(new_settings.ffmpeg_path.as_ref().map(PathBuf::from));
            set_auto_categorize(new_settings.auto_categorize);
            set_global_proxy_config(new_settings.proxy.clone());
            if let Ok(mut cmd_guard) = self.post_cmd_shared.lock() {
                *cmd_guard = new_settings.post_download_cmd.clone();
            }
            let _ = set_start_with_windows(new_settings.start_with_windows);
            new_settings.save_to_disk(&self.settings_path);
            self.settings = new_settings;
        }

        let snap_opt = self.cached_snapshot.lock().ok().and_then(|g| g.clone());
        if let Some(snap) = snap_opt {
            self.progress_dialog
                .show(ctx, &snap, &self.speed_history_mbs);
        }

        if has_active && !is_minimized {
            ctx.request_repaint_after(Duration::from_millis(80));
        }
    }
}

fn render_toolbar(app: &mut IdmApp, ctx: &egui::Context) {
    egui::TopBottomPanel::top("top_toolbar").show(ctx, |ui| {
        ui.horizontal(|ui| {
            ui.heading("IDM Native");
            ui.separator();
            ui.label("URL:");
            let edit = egui::TextEdit::singleline(&mut app.url_input).desired_width(310.0);
            ui.add(edit);

            if ui.button("Add Download").clicked() && !app.url_input.trim().is_empty() {
                app.enqueue_from_inputs(ctx);
            }
            if ui.button("Options...").clicked() {
                app.add_modal_open = true;
            }
            if ui.button("Settings").clicked() {
                app.settings_modal.is_open = true;
            }
            ui.separator();
            ui.label("On Queue Done:");
            if let Ok(mut act) = app.queue_action.lock() {
                egui::ComboBox::from_id_source("queue_done_combo")
                    .selected_text(act.label())
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut *act, QueueCompletionAction::DoNothing, "Do Nothing");
                        ui.selectable_value(&mut *act, QueueCompletionAction::Sleep, "Sleep");
                        ui.selectable_value(&mut *act, QueueCompletionAction::Shutdown, "Shutdown");
                    });
            }
        });
    });
}

fn parse_sha256_spec(raw: &str) -> Option<ChecksumSpec> {
    let clean = raw.trim();
    if clean.is_empty() {
        None
    } else {
        Some(ChecksumSpec {
            algo: ChecksumAlgo::Sha256,
            expected_hex: clean.to_string(),
        })
    }
}

fn parse_proxy_override_input(raw: &str) -> Option<ProxyConfig> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    let (is_socks, rest) = if let Some(r) = lower.strip_prefix("socks5://").or_else(|| lower.strip_prefix("socks5h://")) {
        (true, r)
    } else if let Some(r) = lower.strip_prefix("http://").or_else(|| lower.strip_prefix("https://")) {
        (false, r)
    } else {
        (false, lower.as_str())
    };
    let (host, port_str) = rest.split_once(':')?;
    let port = port_str.trim_end_matches('/').parse::<u16>().ok()?;
    if is_socks {
        Some(ProxyConfig::Socks5 {
            host: host.to_string(),
            port,
            username: None,
            password: None,
        })
    } else {
        Some(ProxyConfig::Http {
            host: host.to_string(),
            port,
            username: None,
            password: None,
        })
    }
}

fn spawn_external_event_watcher(
    rt: &Handle,
    ctx: egui::Context,
    dl: Arc<dyn Downloader>,
    tasks_slot: Arc<Mutex<Vec<DownloadTask>>>,
    notify_enabled: Arc<AtomicBool>,
    post_cmd_shared: Arc<Mutex<Option<String>>>,
    queue_action: Arc<Mutex<QueueCompletionAction>>,
) {
    rt.spawn(async move {
        let mut known_states: HashMap<Uuid, DownloadStatus> = HashMap::new();
        let mut initialized = false;
        let mut was_any_active = false;
        let mut interval = tokio::time::interval(Duration::from_millis(400));

        loop {
            interval.tick().await;
            let Ok(tasks) = dl.list_all().await else {
                ctx.request_repaint();
                continue;
            };
            let post_cmd = post_cmd_shared.lock().ok().and_then(|g| g.clone());
            let changed = detect_transitions_and_notify(
                &tasks,
                &mut known_states,
                initialized,
                notify_enabled.load(Ordering::Relaxed),
                post_cmd.as_deref(),
            );
            let now_active = tasks.iter().any(|t| {
                matches!(
                    t.status,
                    DownloadStatus::Queued
                        | DownloadStatus::Connecting
                        | DownloadStatus::Downloading
                        | DownloadStatus::Verifying
                )
            });
            if initialized && was_any_active && !now_active {
                if let Ok(act) = queue_action.lock() {
                    execute_queue_completion_action(*act);
                }
            }
            was_any_active = now_active;
            initialized = true;
            if changed {
                if let Ok(mut guard) = tasks_slot.lock() {
                    *guard = tasks;
                }
            }
            ctx.request_repaint();
        }
    });
}

fn detect_transitions_and_notify(
    tasks: &[DownloadTask],
    known: &mut HashMap<Uuid, DownloadStatus>,
    initialized: bool,
    notify: bool,
    post_cmd: Option<&str>,
) -> bool {
    let mut changed = tasks.len() != known.len();
    for t in tasks {
        let prev = known.insert(t.id, t.status);
        if prev != Some(t.status) {
            changed = true;
            if initialized {
                handle_task_transition(t, prev, notify, post_cmd);
            }
        }
    }
    changed
}

fn handle_task_transition(
    task: &DownloadTask,
    prev: Option<DownloadStatus>,
    notify: bool,
    post_cmd: Option<&str>,
) {
    if prev == Some(task.status) {
        return;
    }
    match task.status {
        DownloadStatus::Completed => {
            if let Some(cmd) = post_cmd {
                spawn_post_download_hook(cmd, &task.target_path, &task.filename);
            }
            if notify {
                let size = task.total_bytes.unwrap_or(task.downloaded_bytes);
                let now_ms = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_millis() as i64)
                    .unwrap_or(0);
                let elapsed_sec = ((now_ms - task.created_at_epoch_ms).max(1000) as u64) / 1000;
                let avg_speed = size / elapsed_sec.max(1);
                notify_download_completed(&task.filename, size, avg_speed);
            }
        }
        DownloadStatus::Failed if notify => {
            let err = task.error_message.as_deref().unwrap_or("Network or I/O error");
            notify_download_failed(&task.filename, err);
        }
        _ => {}
    }
}
