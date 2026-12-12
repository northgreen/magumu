//! Explicit, isolated SQLite storage baseline; run with --ignored --exact.
//! MAGUMU_BASELINE_SCALE=quick|full selects the declared population ladder.
//! MAGUMU_BASELINE_SAMPLES selects 100..=1000 observations per metric.
mod performance_storage {
    pub mod disk;
    pub mod fixture;
    pub mod managed;
    pub mod pages;
    pub mod report;
    pub mod reset;
}

use performance_storage::{disk, fixture, managed, report};

#[tokio::test]
#[ignore = "explicit storage performance collection"]
async fn performance_storage() -> report::Result<()> {
    tokio::task::LocalSet::new().run_until(collect()).await
}

async fn collect() -> report::Result<()> {
    let config = report::Config::read()?;
    let mut samples = report::Samples::new(&config);
    let result = report::catch_async(async {
        for &scale in config.scales() {
            eprintln!("storage baseline: preparing {scale} messages/entities");
            let directory = tempfile::tempdir()?;
            let snapshot = fixture::snapshot(directory.path(), scale)?;
            disk::sample(&snapshot, directory.path(), scale, &mut samples)?;
            managed::sample(snapshot, directory.path(), scale, &mut samples)
                .await?;
            directory.close()?;
        }
        samples.check()?;
        Ok(())
    })
    .await;
    report::write(&config, &samples, &result)?;
    result
}

#[tokio::test]
#[ignore = "explicit induced assertion, shutdown and error JSON verification"]
async fn performance_storage_failure_cleanup() -> report::Result<()> {
    tokio::task::LocalSet::new()
        .run_until(async {
            let config = report::Config::read()?;
            let mut samples = report::Samples::new(&config);
            let result = report::catch_async(async {
                let directory = tempfile::tempdir()?;
                let snapshot = fixture::snapshot(directory.path(), 1000)?;
                managed::failure_probe(
                    snapshot,
                    directory.path(),
                    1000,
                    &mut samples,
                )
                .await
            })
            .await;
            report::write(&config, &samples, &result)?;
            samples.ensure_drained()?;
            let error = result
                .err()
                .ok_or("injected validation unexpectedly passed")?;
            assert!(
                error
                    .to_string()
                    .contains("injected managed validation failure")
            );
            let path = std::env::var_os("MAGUMU_BASELINE_OUTPUT")
                .ok_or("MAGUMU_BASELINE_OUTPUT is required")?;
            let document: serde_json::Value =
                serde_json::from_slice(&std::fs::read(path)?)?;
            assert_eq!(document["status"], "error");
            assert_eq!(
                document["raw_samples"]["storage.1000.checkpoint_generation_delta"]["values"],
                serde_json::json!([1]),
            );
            assert_eq!(
                document["correctness"]["managed_applications_created"],
                1
            );
            assert_eq!(
                document["correctness"]["managed_applications_closed"],
                1
            );
            assert_eq!(
                document["correctness"]["live_endpoints_after_shutdown_max"],
                0
            );
            assert_eq!(
                document["correctness"]["application_shutdown_joined"],
                true
            );
            Ok(())
        })
        .await
}
