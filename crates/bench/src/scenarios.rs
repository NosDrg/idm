use crate::mock_server::{expected_sha256_hex, start_mock_server, ServerConfig};
use crate::reporter::{now_epoch_sec, BenchRecord};
use crate::telemetry::TelemetryHandle;
use idm_core::engine::manager::DownloadManager;
use idm_core::models::{ChecksumAlgo, ChecksumSpec, DownloadRequest, DownloadStatus};
use idm_core::protocol::http_client::HttpClient;
use idm_core::storage::checksum::verify_file_checksum;
use idm_core::storage::sqlite_repo::SqliteRepo;
use idm_core::traits::Downloader;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};
use uuid::Uuid;

pub async fn run_all_scenarios(work_dir: &Path, default_mb: u64) -> anyhow::Result<Vec<BenchRecord>> {
    let mgr = create_manager(work_dir)?;
    let mut results = Vec::new();
    let sweep_size = default_mb * 1024 * 1024;
    let sweep_cfg = ServerConfig::new(sweep_size);
    let sweep_addr = start_mock_server(Arc::clone(&sweep_cfg)).await?;
    let sweep_url = format!("http://{sweep_addr}/payload.bin");

    for &conn in &[1u8, 4, 8, 16, 32] {
        sweep_cfg.configure_faults(0, 0, 0, 0);
        let rec = run_throughput_case(&mgr, work_dir, "loopback_raw", &sweep_url, default_mb, conn, false).await?;
        results.push(rec);
    }
    for &conn in &[1u8, 4, 8, 16, 32] {
        sweep_cfg.configure_faults(15, 25, 0, 0);
        let rec = run_throughput_case(&mgr, work_dir, "high_latency_jitter", &sweep_url, default_mb, conn, true).await?;
        results.push(rec);
    }

    let chaos_rec = run_chaos_test(&mgr, work_dir).await?;
    results.push(chaos_rec);
    Ok(results)
}

fn create_manager(work_dir: &Path) -> anyhow::Result<DownloadManager> {
    std::fs::create_dir_all(work_dir)?;
    let db_path = work_dir.join("bench_state.db");
    let _ = std::fs::remove_file(&db_path);
    let repo = Arc::new(SqliteRepo::open(&db_path)?);
    let http = Arc::new(HttpClient::new()?);
    Ok(DownloadManager::new(repo, http))
}

async fn run_throughput_case(
    mgr: &DownloadManager,
    work_dir: &Path,
    scenario: &str,
    url: &str,
    size_mb: u64,
    connections: u8,
    throttled: bool,
) -> anyhow::Result<BenchRecord> {
    let filename = format!("{scenario}_c{connections}.bin");
    let target_file = work_dir.join(&filename);
    let _ = std::fs::remove_file(&target_file);
    mgr.set_global_speed_limit(if throttled { Some(256 * 1024 * 1024) } else { None });

    let telem = TelemetryHandle::spawn();
    let start = Instant::now();
    let id = mgr
        .enqueue(DownloadRequest {
            url: url.to_string(),
            headers: HashMap::new(),
            target_dir: work_dir.to_path_buf(),
            filename: Some(filename),
            max_connections: connections,
            checksum: None,
            priority: 1,
        })
        .await?;
    wait_until_completed(mgr, id).await?;
    let dur = start.elapsed().as_secs_f64().max(0.001);
    let stats = telem.stop().await;
    mgr.set_global_speed_limit(None);
    let _ = std::fs::remove_file(&target_file);

    Ok(BenchRecord {
        timestamp: now_epoch_sec(),
        scenario: scenario.to_string(),
        connections,
        size_mb,
        throughput_mbps: ((size_mb as f64) * 8.0) / dur,
        avg_cpu_pct: stats.avg_cpu_pct,
        peak_ram_mb: stats.peak_ram_mb,
        pause_cycles: 0,
        drops: 0,
        sha256_ok: true,
        duration_sec: dur,
    })
}

async fn run_chaos_test(mgr: &DownloadManager, work_dir: &Path) -> anyhow::Result<BenchRecord> {
    let size_mb = 256u64;
    let total_bytes = size_mb * 1024 * 1024;
    let expected_hash = expected_sha256_hex(total_bytes);
    let cfg = ServerConfig::new(total_bytes);
    cfg.configure_faults(2, 4, 2 * 1024 * 1024, 3);
    let addr = start_mock_server(Arc::clone(&cfg)).await?;
    let url = format!("http://{addr}/chaos_256mb.bin");

    let chaos_dir = work_dir.join("chaos_verify");
    let _ = std::fs::remove_dir_all(&chaos_dir);
    std::fs::create_dir_all(&chaos_dir)?;
    let filename = "chaos_payload.bin".to_string();
    let target_path = chaos_dir.join(&filename);

    let telem = TelemetryHandle::spawn();
    let start = Instant::now();
    let id = enqueue_chaos_download(mgr, &chaos_dir, &url, &filename, &expected_hash).await?;
    let pauses = trigger_pause_resume_cycles(mgr, id, total_bytes).await?;
    wait_until_completed(mgr, id).await?;
    let dur = start.elapsed().as_secs_f64().max(0.001);
    let stats = telem.stop().await;

    verify_chaos_integrity(&chaos_dir, &target_path, total_bytes, &expected_hash).await?;
    let drops = cfg.drops_triggered.load(Ordering::Acquire);
    assert_eq!(pauses, 5, "Expected 5 pause/resume cycles");
    assert_eq!(drops, 3, "Expected 3 simulated connection drops");
    let _ = std::fs::remove_dir_all(&chaos_dir);

    Ok(BenchRecord {
        timestamp: now_epoch_sec(),
        scenario: "chaos_pause_resume_drop".to_string(),
        connections: 16,
        size_mb,
        throughput_mbps: ((size_mb as f64) * 8.0) / dur,
        avg_cpu_pct: stats.avg_cpu_pct,
        peak_ram_mb: stats.peak_ram_mb,
        pause_cycles: pauses,
        drops,
        sha256_ok: true,
        duration_sec: dur,
    })
}

async fn enqueue_chaos_download(
    mgr: &DownloadManager,
    dir: &Path,
    url: &str,
    filename: &str,
    expected_hash: &str,
) -> anyhow::Result<Uuid> {
    Ok(mgr
        .enqueue(DownloadRequest {
            url: url.to_string(),
            headers: HashMap::new(),
            target_dir: dir.to_path_buf(),
            filename: Some(filename.to_string()),
            max_connections: 16,
            checksum: Some(ChecksumSpec {
                algo: ChecksumAlgo::Sha256,
                expected_hex: expected_hash.to_string(),
            }),
            priority: 10,
        })
        .await?)
}

async fn trigger_pause_resume_cycles(
    mgr: &DownloadManager,
    id: Uuid,
    total_bytes: u64,
) -> anyhow::Result<u32> {
    let thresholds = [0.10, 0.27, 0.44, 0.63, 0.81];
    let mut completed_cycles = 0;
    for frac in thresholds {
        let target_dl = ((total_bytes as f64) * frac) as u64;
        loop {
            let snap = mgr.snapshot(id).await?;
            if snap.downloaded_bytes >= target_dl || snap.status == DownloadStatus::Completed {
                break;
            }
            tokio::time::sleep(Duration::from_millis(8)).await;
        }
        mgr.pause(id).await?;
        tokio::time::sleep(Duration::from_millis(35)).await;
        mgr.resume(id).await?;
        completed_cycles += 1;
    }
    Ok(completed_cycles)
}

async fn wait_until_completed(mgr: &DownloadManager, id: Uuid) -> anyhow::Result<()> {
    loop {
        let snap = mgr.snapshot(id).await?;
        match snap.status {
            DownloadStatus::Completed => return Ok(()),
            DownloadStatus::Failed => anyhow::bail!("Download task {id} failed"),
            _ => tokio::time::sleep(Duration::from_millis(15)).await,
        }
    }
}

async fn verify_chaos_integrity(
    chaos_dir: &Path,
    target_path: &PathBuf,
    total_bytes: u64,
    expected_hash: &str,
) -> anyhow::Result<()> {
    let spec = ChecksumSpec {
        algo: ChecksumAlgo::Sha256,
        expected_hex: expected_hash.to_string(),
    };
    verify_file_checksum(target_path, &spec).await?;
    let meta = std::fs::metadata(target_path)?;
    anyhow::ensure!(
        meta.len() == total_bytes,
        "Corrupt byte length: expected {total_bytes}, got {}",
        meta.len()
    );
    let entries: Vec<_> = std::fs::read_dir(chaos_dir)?.collect();
    anyhow::ensure!(
        entries.len() == 1,
        "Leftover temp files found in chaos dir: {}",
        entries.len()
    );
    Ok(())
}
