use std::path::PathBuf;

use laravel::console::{Console, command};

use crate::statement_reading::benchmark::runner::{BenchmarkFileConfig, run_benchmark};

/// Run the cost-capped statement extraction provider benchmark.
#[command("benchmark:statement-extraction")]
pub async fn statement_extraction(
    /// Path to the benchmark JSON configuration file.
    config: PathBuf,
    console: &mut Console,
) -> laravel::Result<()> {
    let raw = tokio::fs::read(&config).await?;
    let file_config: BenchmarkFileConfig = serde_json::from_slice(&raw)
        .map_err(|error| laravel::Error::msg(format!("benchmark config is invalid JSON: {error}")))?;
    let report = run_benchmark(&file_config.resolve()?).await?;

    if report.complete {
        console.success(format!(
            "Benchmark {} completed with estimated known cost ${:.4}",
            report.run_id, report.estimated_cost_usd
        ));
    } else {
        console.warn(format!(
            "Benchmark {} stopped at the cost cap with estimated known cost ${:.4}; report is incomplete",
            report.run_id, report.estimated_cost_usd
        ));
    }
    Ok(())
}
