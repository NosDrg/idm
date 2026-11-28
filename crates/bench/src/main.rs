mod mock_server;
mod reporter;
mod scenarios;
mod telemetry;

use reporter::{append_csv, print_markdown_table};
use scenarios::run_all_scenarios;
use std::path::PathBuf;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let default_mb = std::env::args()
        .nth(1)
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(512);

    let work_dir = std::env::temp_dir().join("idm_bench_workspace");
    let records = run_all_scenarios(&work_dir, default_mb).await?;

    print_markdown_table(&records);
    let csv_path = PathBuf::from("bench_results.csv");
    append_csv(&csv_path, &records)?;

    let _ = std::fs::remove_dir_all(&work_dir);
    Ok(())
}
