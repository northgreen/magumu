//! Isolated core, configuration and lifecycle samples for the 2026 runner.

#[path = "../../compat-native/tests/performance/allocator.rs"]
mod allocator;
#[path = "performance_baseline/calls.rs"]
mod calls;
#[path = "performance_baseline/configuration.rs"]
mod configuration;
#[path = "performance_baseline/lifecycle.rs"]
mod lifecycle;
#[path = "performance_baseline/measurement.rs"]
mod measurement;
#[path = "performance_baseline/report.rs"]
mod report;
#[path = "performance_baseline/resources.rs"]
mod resources;
#[path = "performance_baseline/service.rs"]
mod service;
#[path = "performance_baseline/thread_probe.rs"]
mod thread_probe;
#[path = "performance_baseline/transitions.rs"]
mod transitions;

use composition_compat::{Error, Result};
use composition_host::Application;
use report::{Collection, Config};
use std::{fmt::Display, future::Future};

/// Run this test binary alone; its allocator measures the complete process.
#[tokio::test(flavor = "current_thread")]
#[ignore = "business-samples-v2 producer; run alone with --test-threads=1"]
async fn managed_core_configuration_and_lifecycle() {
    let output = std::env::var_os("MAGUMU_BASELINE_OUTPUT")
        .filter(|value| !value.is_empty())
        .expect("MAGUMU_BASELINE_OUTPUT must name the JSON output file");
    let config = Config::read();
    let result = match &config {
        Ok(config) => {
            tokio::task::LocalSet::new()
                .run_until(collect(config.samples))
                .await
        }
        Err(error) => Err(error.clone()),
    };
    let document = report::document(
        config.as_ref().ok(),
        "managed-core-lifecycle-v2",
        &result,
    );
    report::write_atomic(std::path::Path::new(&output), &document)
        .expect("atomically write the core baseline JSON");
    assert!(result.is_ok(), "{}", document["error"]);
}

/// Each lifecycle round owns one application, then the steady workload owns one.
async fn collect(samples: usize) -> Result<Collection> {
    let mut collection = lifecycle::sample(samples).await?;
    let app = Application::new_interactive().await?;
    let measured = app.clone();
    let result = joined(tokio::task::spawn_local(async move {
        measured.start().await?;
        let mut collection = calls::sample(&measured, samples).await?;
        collection.extend(transitions::sample(&measured, samples).await?);
        collection.extend(configuration::sample(&measured, samples).await?);
        collection.extend(resources::sample(&measured, samples).await?);
        require(
            measured.status().await?.fibers.len() == 1,
            "steady workload left a component outside the application root",
        )?;
        Ok(collection)
    }))
    .await;
    let result = finish(result, shutdown_checked(&app).await)?;
    collection.extend(result);
    collection.check(samples)?;
    Ok(collection)
}

/// Turn a worker panic into a result so the application owner still shuts down.
async fn joined<T>(task: tokio::task::JoinHandle<Result<T>>) -> Result<T> {
    task.await
        .map_err(|error| Error::Panicked(error.to_string()))?
}

/// Wait for the real tree removal before checking executor and compute closure.
async fn shutdown_checked(app: &Application) -> Result<()> {
    app.shutdown().await?;
    require(
        app.executor().live_endpoints() == 0,
        "shutdown left endpoints",
    )?;
    let compute = app.compute().status();
    require(
        compute.closed && compute.active == 0,
        "shutdown left the compute pool open or active",
    )?;
    require(app.workers().is_none(), "shutdown retained worker domains")
}

/// Keep the original typed operation error when cleanup succeeds.
fn finish<T>(result: Result<T>, cleanup: Result<()>) -> Result<T> {
    match (result, cleanup) {
        (Ok(value), Ok(())) => Ok(value),
        (Err(error), Ok(())) | (Ok(_), Err(error)) => Err(error),
        (Err(error), Err(cleanup)) => {
            Err(failure(format!("{error}; cleanup: {cleanup}")))
        }
    }
}

fn failure(error: impl Display) -> Error {
    Error::InvalidOperation(error.to_string())
}

fn require(condition: bool, message: &str) -> Result<()> {
    if !condition {
        return Err(failure(message));
    }
    Ok(())
}

/// Bound observations while leaving the owner responsible for accepted work.
async fn bounded<T>(operation: impl Future<Output = Result<T>>) -> Result<T> {
    tokio::time::timeout(std::time::Duration::from_secs(30), operation)
        .await
        .map_err(|_| failure("baseline operation exceeded 30 seconds"))?
}
