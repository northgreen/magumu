//! Explicit business samples for the external 2026 baseline runner.
//! Construction, resets, validation and shutdown stay outside timed regions.

use composition_compat::{Error, Result};
use composition_host::Application;
use futures_util::FutureExt;
use magumu_run_controller::{
    AgentSettings, DemoModel, Journal, Model, Tools, start_in_application,
};
use std::{
    collections::BTreeMap, fmt::Display, panic::AssertUnwindSafe, rc::Rc,
};

#[path = "performance_baseline/report.rs"]
mod report;
#[path = "performance_baseline/ui.rs"]
mod ui;
#[path = "performance_baseline/workload.rs"]
mod workload;

/// Collect production hot paths; the outer runner owns calibration and builds.
#[tokio::test(flavor = "current_thread")]
#[ignore = "explicit business-samples-v1 producer; outer runner calibrates"]
async fn managed_business_hotpaths() {
    let output = std::env::var_os("MAGUMU_BASELINE_OUTPUT")
        .filter(|value| !value.is_empty())
        .expect("MAGUMU_BASELINE_OUTPUT must name the JSON output file");
    let config = report::Config::read();
    let result = match &config {
        Ok(config) => {
            tokio::task::LocalSet::new()
                .run_until(collect(config))
                .await
        }
        Err(error) => Err(failure(error)),
    };
    let document = report::document(config.as_ref().ok(), &result);
    report::write_atomic(std::path::Path::new(&output), &document)
        .expect("atomically write business baseline JSON");
    assert!(result.is_ok(), "{}", document["error"]);
}

/// Own all domains until the original application has drained and joined them.
async fn collect(config: &report::Config) -> Result<report::Collection> {
    let directory = tempfile::tempdir().map_err(failure)?;
    let application = Application::new_interactive().await?;
    let result = AssertUnwindSafe(sample_application(
        &application,
        directory.path(),
        config.samples,
    ))
    .catch_unwind()
    .await;
    let shutdown = application.shutdown().await;
    let cleanup = directory.close().map_err(failure);
    finish(finish(caught(result), shutdown), cleanup)
}

/// Keep the actor root on this backend LocalSet while the UI domain executes.
async fn sample_application(
    application: &Application,
    directory: &std::path::Path,
    samples: usize,
) -> Result<report::Collection> {
    let session = start_in_application(
        application.clone(),
        AgentSettings::demo(),
        BTreeMap::from([("demo".into(), Rc::new(DemoModel) as Rc<dyn Model>)]),
        Tools::in_application(application.clone()),
        Journal::memory(),
        workload::history(directory)?,
    )
    .map_err(failure)?;
    let snapshot = session.client.snapshot().await.map_err(failure)?;
    workload::check_history(&snapshot)?;
    let mut collection =
        workload::sample(&session.client, &snapshot, directory, samples)
            .await?;
    collection
        .series
        .extend(ui::sample_in_domain(application, snapshot, samples).await?);
    collection.check(samples)?;
    Ok(collection)
}

/// Convert foreign public errors into the UI domain's owned error type.
fn failure(error: impl Display) -> Error {
    Error::Script(error.to_string())
}

/// Fail with a specific correctness diagnostic before publishing statistics.
fn require(condition: bool, message: &str) -> Result<()> {
    if !condition {
        return Err(failure(message));
    }
    Ok(())
}

/// Preserve both measurement and cleanup failures when an operation fails.
fn finish<T>(result: Result<T>, cleanup: Result<()>) -> Result<T> {
    match (result, cleanup) {
        (Ok(value), Ok(())) => Ok(value),
        (Err(error), Ok(())) | (Ok(_), Err(error)) => Err(error),
        (Err(error), Err(cleanup)) => {
            Err(failure(format!("{error}; cleanup: {cleanup}")))
        }
    }
}

/// Turn caught panics into a failed sample so explicit shutdown still runs.
fn caught<T>(result: std::thread::Result<Result<T>>) -> Result<T> {
    result.unwrap_or_else(|payload| {
        let message = payload
            .downcast_ref::<String>()
            .map(String::as_str)
            .or_else(|| payload.downcast_ref::<&str>().copied())
            .unwrap_or("unknown panic payload");
        Err(failure(format!("business hotpath panicked: {message}")))
    })
}
