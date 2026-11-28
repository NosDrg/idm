#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

pub mod os;
pub mod ui;

use crate::os::clipboard_monitor::ClipboardMonitor;
use crate::os::windows_registry_installer::{
    ensure_native_host_registered, DEFAULT_EXTENSION_ID,
};
use crate::ui::main_window::IdmApp;
use crate::ui::tray::SystemTrayManager;
use idm_core::engine::manager::DownloadManager;
use idm_core::ipc::named_pipe_server::NamedPipeServer;
use idm_core::ipc::protocol_schema::{IpcRequest, NAMED_PIPE_PATH};
use idm_core::protocol::http_client::HttpClient;
use idm_core::storage::sqlite_repo::SqliteRepo;
use idm_core::traits::{Downloader, IpcTransport};
use std::fs::{self, OpenOptions};
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::windows::named_pipe::ClientOptions;
use tokio::runtime::Runtime;
use tokio::sync::mpsc;

fn main() -> anyhow::Result<()> {
    init_logging();

    let rt = Runtime::new()?;
    if rt.block_on(notify_existing_instance()) {
        return Ok(());
    }

    if let Ok(exe) = std::env::current_exe() {
        let host_exe = exe.with_file_name("idm-native-host.exe");
        let _ = ensure_native_host_registered(&host_exe, &[DEFAULT_EXTENSION_ID]);
    }

    let data_dir = app_data_dir();
    let db_path = data_dir.join("downloads.db");
    let settings_path = data_dir.join("settings.json");

    let repo = Arc::new(SqliteRepo::open(&db_path)?);
    let http = Arc::new(HttpClient::new()?);
    let manager: Arc<dyn Downloader> = Arc::new(DownloadManager::new(repo, http));

    let ipc_server = Arc::new(NamedPipeServer::new(NAMED_PIPE_PATH, Arc::clone(&manager)));
    let ipc_show_flag = Arc::clone(&ipc_server.show_window_requested);
    let ipc_runner = Arc::clone(&ipc_server);
    rt.spawn(async move {
        let _ = ipc_runner.serve().await;
    });

    let clipboard_enabled = Arc::new(AtomicBool::new(true));
    let (clip_tx, clip_rx) = mpsc::channel(16);
    let clip_monitor = ClipboardMonitor::new(Arc::clone(&clipboard_enabled));
    rt.spawn(async move {
        clip_monitor.run(clip_tx).await;
    });

    let start_in_tray = std::env::args()
        .any(|arg| arg == "--tray" || arg == "--minimized");

    let tray = SystemTrayManager::init().ok();
    let handle = rt.handle().clone();

    let native_options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([920.0, 540.0])
            .with_min_inner_size([640.0, 360.0])
            .with_visible(!start_in_tray),
        ..Default::default()
    };

    eframe::run_native(
        "IDM Native Download Manager",
        native_options,
        Box::new(move |_cc| {
            Box::new(IdmApp::new(
                manager,
                handle,
                clipboard_enabled,
                clip_rx,
                tray,
                settings_path,
                ipc_show_flag,
            ))
        }),
    )
    .map_err(|e| {
        tracing::error!("Fatal eframe error: {e}");
        anyhow::anyhow!("eframe error: {e}")
    })?;

    Ok(())
}

async fn notify_existing_instance() -> bool {
    let Ok(client) = ClientOptions::new().open(NAMED_PIPE_PATH) else {
        return false;
    };
    let (reader, mut writer) = tokio::io::split(client);
    let Ok(mut payload) = serde_json::to_vec(&IpcRequest::ShowWindow) else {
        return false;
    };
    payload.push(b'\n');
    if writer.write_all(&payload).await.is_err() || writer.flush().await.is_err() {
        return false;
    }
    let mut buf_reader = BufReader::new(reader);
    let mut line = String::new();
    buf_reader.read_line(&mut line).await.is_ok()
}

fn app_data_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join("idm")
}

fn init_logging() {
    let log_dir = app_data_dir();
    let _ = fs::create_dir_all(&log_dir);
    let log_path = log_dir.join("app.log");

    if let Ok(meta) = fs::metadata(&log_path) {
        if meta.len() > 5 * 1024 * 1024 {
            let _ = fs::rename(&log_path, log_dir.join("app.old.log"));
        }
    }

    if let Ok(file) = OpenOptions::new().create(true).append(true).open(&log_path) {
        let _ = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(Mutex::new(file))
            .try_init();
    } else {
        let _ = tracing_subscriber::fmt().try_init();
    }
}
