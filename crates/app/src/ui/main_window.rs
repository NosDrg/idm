use crate::ui::download_table::{render_download_table, TableAction};
use crate::ui::progress_dialog::ProgressDialog;
use crate::ui::settings_modal::{AppSettings, SettingsModal};
use crate::ui::tray::{SystemTrayManager, TrayEvent};
use idm_core::models::{
    DownloadProgressSnapshot, DownloadRequest, DownloadStatus, DownloadTask,
};
use idm_core::traits::Downloader;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::runtime::Handle;
use tokio::sync::mpsc::Receiver;
use uuid::Uuid;

pub struct IdmApp {
    pub downloader: Arc<dyn Downloader>,
    pub rt: Handle,
    pub url_input: String,
    pub settings: AppSettings,
    pub settings_modal: SettingsModal,
    pub progress_dialog: ProgressDialog,
    pub inspected_id: Option<Uuid>,
    pub cached_tasks: Arc<Mutex<Vec<DownloadTask>>>,
    pub cached_snapshot: Arc<Mutex<Option<DownloadProgressSnapshot>>>,
    pub clipboard_enabled: Arc<AtomicBool>,
    pub clipboard_rx: Receiver<String>,
    pub tray: Option<SystemTrayManager>,
    pub last_refresh: Instant,
}

impl IdmApp {
    pub fn new(
        downloader: Arc<dyn Downloader>,
        rt: Handle,
        clipboard_enabled: Arc<AtomicBool>,
        clipboard_rx: Receiver<String>,
        tray: Option<SystemTrayManager>,
    ) -> Self {
        let settings = AppSettings::default();
        Self {
            downloader,
            rt,
            url_input: String::new(),
            settings_modal: SettingsModal::new(settings.clone()),
            settings,
            progress_dialog: ProgressDialog::new(),
            inspected_id: None,
            cached_tasks: Arc::new(Mutex::new(Vec::new())),
            cached_snapshot: Arc::new(Mutex::new(None)),
            clipboard_enabled,
            clipboard_rx,
            tray,
            last_refresh: Instant::now() - Duration::from_secs(5),
        }
    }

    fn refresh_state(&mut self) {
        if self.last_refresh.elapsed() < Duration::from_millis(250) {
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

    fn handle_table_action(&mut self, action: TableAction) {
        let dl = Arc::clone(&self.downloader);
        match action {
            TableAction::Pause(id) => {
                self.rt.spawn(async move { let _ = dl.pause(id).await; });
            }
            TableAction::Resume(id) => {
                self.rt.spawn(async move { let _ = dl.resume(id).await; });
            }
            TableAction::Cancel(id) => {
                self.rt.spawn(async move { let _ = dl.cancel(id, false).await; });
            }
            TableAction::Inspect(id) => {
                self.inspected_id = Some(id);
                self.progress_dialog.open = true;
            }
        }
    }

    fn poll_background_events(&mut self, ctx: &egui::Context) {
        while let Ok(clip_url) = self.clipboard_rx.try_recv() {
            self.url_input = clip_url;
        }
        let Some(ref tray) = self.tray else {
            return;
        };
        if let Some(ev) = tray.poll_event() {
            let dl = Arc::clone(&self.downloader);
            match ev {
                TrayEvent::ShowWindow => {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                }
                TrayEvent::PauseAll => {
                    self.rt.spawn(async move {
                        if let Ok(tasks) = dl.list_all().await {
                            for t in tasks.into_iter().filter(|t| t.status == DownloadStatus::Downloading) {
                                let _ = dl.pause(t.id).await;
                            }
                        }
                    });
                }
                TrayEvent::ResumeAll => {
                    self.rt.spawn(async move {
                        if let Ok(tasks) = dl.list_all().await {
                            for t in tasks.into_iter().filter(|t| t.status == DownloadStatus::Paused) {
                                let _ = dl.resume(t.id).await;
                            }
                        }
                    });
                }
                TrayEvent::Quit => {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        }
    }
}

impl eframe::App for IdmApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_background_events(ctx);
        self.refresh_state();

        egui::TopBottomPanel::top("top_toolbar").show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.heading("IDM Native");
                ui.separator();
                ui.label("URL:");
                let edit = egui::TextEdit::singleline(&mut self.url_input).desired_width(420.0);
                ui.add(edit);

                if ui.button("Add Download").clicked() && !self.url_input.trim().is_empty() {
                    let req = DownloadRequest {
                        url: self.url_input.trim().to_string(),
                        headers: HashMap::new(),
                        target_dir: self.settings.default_download_dir.clone(),
                        filename: None,
                        max_connections: self.settings.max_connections_per_task,
                        checksum: None,
                        priority: 0,
                    };
                    self.url_input.clear();
                    let dl = Arc::clone(&self.downloader);
                    self.rt.spawn(async move {
                        let _ = dl.enqueue(req).await;
                    });
                }
                if ui.button("Settings").clicked() {
                    self.settings_modal.is_open = true;
                }
            });
        });

        egui::CentralPanel::default().show(ctx, |ui| {
            let tasks = self
                .cached_tasks
                .lock()
                .map(|g| g.clone())
                .unwrap_or_default();
            if let Some(action) = render_download_table(ui, &tasks) {
                self.handle_table_action(action);
            }
        });

        if let Some(new_settings) = self.settings_modal.show(ctx) {
            self.clipboard_enabled
                .store(new_settings.monitor_clipboard, Ordering::Relaxed);
            self.downloader
                .set_global_speed_limit(new_settings.global_speed_limit_kbps.map(|k| k * 1024));
            self.settings = new_settings;
        }

        let snap_opt = self
            .cached_snapshot
            .lock()
            .ok()
            .and_then(|g| g.clone());
        if let Some(snap) = snap_opt {
            self.progress_dialog.show(ctx, &snap);
        }

        ctx.request_repaint_after(Duration::from_millis(250));
    }
}
