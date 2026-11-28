use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use sysinfo::{Pid, ProcessRefreshKind, System};
use tokio::task::JoinHandle;

#[derive(Debug, Clone, Copy)]
pub struct TelemetryStats {
    pub avg_cpu_pct: f64,
    pub peak_ram_mb: f64,
}

pub struct TelemetryHandle {
    stop_flag: Arc<AtomicBool>,
    join_handle: JoinHandle<TelemetryStats>,
}

impl TelemetryHandle {
    pub fn spawn() -> Self {
        let stop_flag = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop_flag);
        let join_handle = tokio::task::spawn_blocking(move || sample_loop(flag));
        Self {
            stop_flag,
            join_handle,
        }
    }

    pub async fn stop(self) -> TelemetryStats {
        self.stop_flag.store(true, Ordering::Release);
        self.join_handle.await.unwrap_or(TelemetryStats {
            avg_cpu_pct: 0.0,
            peak_ram_mb: 0.0,
        })
    }
}

fn sample_loop(stop: Arc<AtomicBool>) -> TelemetryStats {
    let pid = Pid::from_u32(std::process::id());
    let mut sys = System::new();
    let kind = ProcessRefreshKind::new().with_cpu().with_memory();
    let num_cpus = std::thread::available_parallelism()
        .map(|n| n.get() as f64)
        .unwrap_or(1.0);
    sys.refresh_process_specifics(pid, kind);
    let mut cpu_samples = Vec::with_capacity(128);
    let mut peak_ram_bytes = sys.process(pid).map(|p| p.memory()).unwrap_or(0);

    while !stop.load(Ordering::Acquire) {
        std::thread::sleep(Duration::from_millis(100));
        sys.refresh_process_specifics(pid, kind);
        if let Some(proc_info) = sys.process(pid) {
            peak_ram_bytes = peak_ram_bytes.max(proc_info.memory());
            let norm_cpu = (proc_info.cpu_usage() as f64 / num_cpus).clamp(0.0, 100.0);
            cpu_samples.push(norm_cpu);
        }
    }

    let avg_cpu_pct = if cpu_samples.is_empty() {
        0.0
    } else {
        cpu_samples.iter().sum::<f64>() / (cpu_samples.len() as f64)
    };
    let peak_ram_mb = (peak_ram_bytes as f64) / (1024.0 * 1024.0);
    TelemetryStats {
        avg_cpu_pct,
        peak_ram_mb,
    }
}
