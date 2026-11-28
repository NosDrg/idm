use crate::os::notifier::{notify_download_completed, notify_download_failed};
use crate::os::windows_registry_installer::set_start_with_windows;
use crate::ui::download_table::{render_download_table, TableAction};
use crate::ui::progress_dialog::ProgressDialog;
use crate::ui::settings_modal::{AppSettings, SettingsModal};
use crate::ui::tray::{SystemTrayManager, TrayEvent};
use idm_core::models::{
    DownloadProgressSnapshot, DownloadRequest, DownloadStatus, DownloadTask,
};
use idm_core::storage::file_allocator::set_auto_categorize;
use idm_core::storage::muxer::set_custom_ffmpeg_path;
use idm_core::traits::Downloader;
use std::collections::HashMap;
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
    pub settings: AppSettings,
    pub settings_path: PathBuf,
    pub settings_modal: SettingsModal,
    pub progress_dialog: ProgressDialog,
    pub inspected_id: Option<Uuid>,
    pub refresh_modal_task: Option<Uuid>,
    pub refresh_url_input: String,
    pub cached_tasks: Arc<Mutex<Vec<DownloadTask>>>,
    pub cached_snapshot: Arc<Mutex<Option<DownloadProgressSnapshot>>>,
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
        let _ = set_start_with_windows(settings.start_with_windows);
        let notifications_enabled = Arc::new(AtomicBool::new(settings.enable_notifications));
        let start_hidden = std::env::args().any(|a| a == "--tray" || a == "--minimized");

        Self {
            downloader,
            rt,
            url_input: String::new(),
            settings_modal: SettingsModal::new(settings.clone()),
            settings,
            settings_path,
            progress_dialog: ProgressDialog::new(),
            inspected_id: None,
            refresh_modal_task: None,
            refresh_url_input: String::new(),
            cached_tasks: Arc::new(Mutex::new(Vec::new())),
            cached_snapshot: Arc::new(Mutex::new(None)),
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
            TableAction::RefreshLink { id, current_url } => {
                self.refresh_modal_task = Some(id);
                self.refresh_url_input = current_url;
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
                TrayEvent::ShowWindow => {
                    self.restore_main_window(ctx);
                }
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

    fn show_refresh_link_modal(&mut self, ctx: &egui::Context) {
        let Some(task_id) = self.refresh_modal_task else {
            return;
        };
        let mut open = true;
        let mut close_modal = false;
        egui::Window::new("Refresh Download Address")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                ui.label("Paste new signed/refreshed URL (retains existing .idm.part progress):");
                ui.add(egui::TextEdit::singleline(&mut self.refresh_url_input).desired_width(420.0));
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.button("Update & Resume").clicked() && !self.refresh_url_input.trim().is_empty() {
                        let new_url = self.refresh_url_input.trim().to_string();
                        let dl = Arc::clone(&self.downloader);
                        let egui_ctx = ctx.clone();
                        self.rt.spawn(async move {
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

        render_toolbar(self, ctx);
        egui::CentralPanel::default().show(ctx, |ui| {
            if let Some(action) = render_download_table(ui, &tasks) {
                self.handle_table_action(ctx, action);
            }
        });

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
            let _ = set_start_with_windows(new_settings.start_with_windows);
            new_settings.save_to_disk(&self.settings_path);
            self.settings = new_settings;
        }

        let snap_opt = self.cached_snapshot.lock().ok().and_then(|g| g.clone());
        if let Some(snap) = snap_opt {
            self.progress_dialog.show(ctx, &snap);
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
            let edit = egui::TextEdit::singleline(&mut app.url_input).desired_width(420.0);
            ui.add(edit);

            if ui.button("Add Download").clicked() && !app.url_input.trim().is_empty() {
                let req = DownloadRequest {
                    url: app.url_input.trim().to_string(),
                    headers: HashMap::new(),
                    target_dir: app.settings.default_download_dir.clone(),
                    filename: None,
                    max_connections: app.settings.max_connections_per_task,
                    checksum: None,
                    priority: 0,
                };
                app.url_input.clear();
                let dl = Arc::clone(&app.downloader);
                let egui_ctx = ctx.clone();
                app.rt.spawn(async move {
                    let _ = dl.enqueue(req).await;
                    egui_ctx.request_repaint();
                });
            }
            if ui.button("Settings").clicked() {
                app.settings_modal.is_open = true;
            }
        });
    });
}

fn spawn_external_event_watcher(
    rt: &Handle,
    ctx: egui::Context,
    dl: Arc<dyn Downloader>,
    tasks_slot: Arc<Mutex<Vec<DownloadTask>>>,
    notify_enabled: Arc<AtomicBool>,
) {
    rt.spawn(async move {
        let mut known_states: HashMap<Uuid, DownloadStatus> = HashMap::new();
        let mut initialized = false;
        let mut interval = tokio::time::interval(Duration::from_millis(400));

        loop {
            interval.tick().await;
            let Ok(tasks) = dl.list_all().await else {
                ctx.request_repaint();
                continue;
            };
            let changed = detect_transitions_and_notify(
                &tasks,
                &mut known_states,
                initialized,
                notify_enabled.load(Ordering::Relaxed),
            );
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
) -> bool {
    let mut changed = tasks.len() != known.len();
    for t in tasks {
        let prev = known.insert(t.id, t.status);
        if prev != Some(t.status) {
            changed = true;
            if initialized && notify {
                fire_transition_toast(t, prev);
            }
        }
    }
    changed
}

fn fire_transition_toast(task: &DownloadTask, prev: Option<DownloadStatus>) {
    if prev == Some(task.status) {
        return;
    }
    match task.status {
        DownloadStatus::Completed => {
            let size = task.total_bytes.unwrap_or(task.downloaded_bytes);
            let now_ms = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_millis() as i64)
                .unwrap_or(0);
            let elapsed_sec = ((now_ms - task.created_at_epoch_ms).max(1000) as u64) / 1000;
            let avg_speed = size / elapsed_sec.max(1);
            notify_download_completed(&task.filename, size, avg_speed);
        }
        DownloadStatus::Failed => {
            let err = task.error_message.as_deref().unwrap_or("Network or I/O error");
            notify_download_failed(&task.filename, err);
        }
        _ => {}
    }
}
