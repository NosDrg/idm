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
use idm_core::ipc::protocol_schema::NAMED_PIPE_PATH;
use idm_core::protocol::http_client::HttpClient;
use idm_core::storage::sqlite_repo::SqliteRepo;
use idm_core::traits::{Downloader, IpcTransport};
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use tokio::runtime::Runtime;
use tokio::sync::mpsc;

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt::init();

    if let Ok(exe) = std::env::current_exe() {
        let host_exe = exe.with_file_name("native-host.exe");
        let _ = ensure_native_host_registered(&host_exe, &[DEFAULT_EXTENSION_ID]);
    }

    let rt = Runtime::new()?;
    let db_path = app_data_db_path();
    let repo = Arc::new(SqliteRepo::open(&db_path)?);
    let http = Arc::new(HttpClient::new()?);
    let manager: Arc<dyn Downloader> = Arc::new(DownloadManager::new(repo, http));

    let ipc_server = Arc::new(NamedPipeServer::new(
        NAMED_PIPE_PATH,
        Arc::clone(&manager),
    ));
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

    let tray = SystemTrayManager::init().ok();
    let handle = rt.handle().clone();

    let native_options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([920.0, 540.0])
            .with_min_inner_size([640.0, 360.0]),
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
            ))
        }),
    )
    .map_err(|e| anyhow::anyhow!("eframe error: {e}"))?;

    Ok(())
}

fn app_data_db_path() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join("IDMNative")
        .join("downloads.db")
}
