use std::fs::OpenOptions;
use std::io::Write;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

pub const CSV_HEADER: &str = "timestamp,scenario,connections,size_mb,throughput_mbps,avg_cpu_pct,peak_ram_mb,pause_cycles,drops,sha256_ok,duration_sec";

#[derive(Debug, Clone)]
pub struct BenchRecord {
    pub timestamp: u64,
    pub scenario: String,
    pub connections: u8,
    pub size_mb: u64,
    pub throughput_mbps: f64,
    pub avg_cpu_pct: f64,
    pub peak_ram_mb: f64,
    pub pause_cycles: u32,
    pub drops: u32,
    pub sha256_ok: bool,
    pub duration_sec: f64,
}

pub fn now_epoch_sec() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn print_markdown_table(records: &[BenchRecord]) {
    println!(
        "| Scenario | Conn | Size (MB) | Throughput (Mbps) | Avg CPU (%) | Peak RAM (MB) | Pauses | Drops | SHA256 OK | Duration (s) |"
    );
    println!(
        "|---|---:|---:|---:|---:|---:|---:|---:|:---:|---:|"
    );
    for r in records {
        println!(
            "| {} | {} | {} | {:.2} | {:.2} | {:.2} | {} | {} | {} | {:.3} |",
            r.scenario,
            r.connections,
            r.size_mb,
            r.throughput_mbps,
            r.avg_cpu_pct,
            r.peak_ram_mb,
            r.pause_cycles,
            r.drops,
            r.sha256_ok,
            r.duration_sec
        );
    }
}

pub fn append_csv(path: &Path, records: &[BenchRecord]) -> anyhow::Result<()> {
    let write_header = !path.exists() || path.metadata().map(|m| m.len() == 0).unwrap_or(true);
    let mut file = OpenOptions::new().create(true).append(true).open(path)?;
    if write_header {
        writeln!(file, "{CSV_HEADER}")?;
    }
    for r in records {
        writeln!(
            file,
            "{},{},{},{},{:.2},{:.2},{:.2},{},{},{},{:.4}",
            r.timestamp,
            r.scenario,
            r.connections,
            r.size_mb,
            r.throughput_mbps,
            r.avg_cpu_pct,
            r.peak_ram_mb,
            r.pause_cycles,
            r.drops,
            r.sha256_ok,
            r.duration_sec
        )?;
    }
    Ok(())
}
