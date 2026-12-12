//! Independent production Markdown/cache/render samples for the 2026 runner.

#[path = "../../compat-native/tests/performance/allocator.rs"]
mod allocator;
#[path = "performance_render/busy.rs"]
mod busy;
#[path = "performance_render/counters.rs"]
mod counters;
#[path = "../../host/tests/performance_baseline/measurement.rs"]
mod measurement;
#[path = "performance_render/progress.rs"]
mod progress;
#[path = "../../host/tests/performance_baseline/report.rs"]
mod report;
#[path = "performance_render/sample.rs"]
mod sample;
#[path = "performance_render/workload.rs"]
mod workload;

use composition_compat::{Error, Result};
use composition_host::Application;
use magumu_run_controller::{
    AgentSettings, DemoModel, Journal, Model, Tools, start_in_application,
};
use std::{collections::BTreeMap, fmt::Display, rc::Rc};

/// The outer runner serializes this binary against other allocator producers.
#[tokio::test(flavor = "current_thread")]
#[ignore = "business-samples-v2 producer; run alone with --test-threads=1"]
async fn managed_markdown_parser_cache_and_draw() {
    let output = std::env::var_os("MAGUMU_BASELINE_OUTPUT")
        .filter(|value| !value.is_empty())
        .expect("MAGUMU_BASELINE_OUTPUT must name the JSON output file");
    let config = report::Config::read();
    let progress = progress::Progress::default();
    let result = match &config {
        Ok(config) => {
            tokio::task::LocalSet::new()
                .run_until(collect(config.samples, progress.clone()))
                .await
        }
        Err(error) => Err(error.clone()),
    };
    let document = progress.document(config.as_ref().ok(), &result);
    report::write_atomic(std::path::Path::new(&output), &document)
        .expect("atomically write render baseline JSON");
    assert!(result.is_ok(), "{}", document["error"]);
}

async fn collect(samples: usize, progress: progress::Progress) -> Result<()> {
    let directory = tempfile::tempdir().map_err(failure)?;
    let app = Application::new_interactive().await?;
    let measuring = app.clone();
    let path = directory.path().to_owned();
    let recording = progress.clone();
    let result = tokio::task::spawn_local(async move {
        measure_application(&measuring, path, samples, recording).await
    })
    .await
    .map_err(|error| Error::Panicked(error.to_string()))
    .and_then(|result| result);
    let shutdown = app.shutdown().await;
    if shutdown.is_ok() {
        let mut closed = report::Collection::default();
        closed.verified("application_shutdown_joined");
        progress.publish(closed);
    }
    let endpoints = require(
        app.executor().live_endpoints() == 0,
        "render shutdown left executor endpoints",
    );
    let result = finish(finish(result, shutdown), endpoints);
    let removed = directory.close().map_err(failure);
    if removed.is_ok() {
        let mut closed = report::Collection::default();
        closed.verified("temporary_state_removed");
        progress.publish(closed);
    }
    finish(result, removed)?;
    progress.check(samples)
}

async fn measure_application(
    app: &Application,
    directory: std::path::PathBuf,
    samples: usize,
    progress: progress::Progress,
) -> Result<()> {
    let session = start_in_application(
        app.clone(),
        AgentSettings::demo(),
        BTreeMap::from([("demo".into(), Rc::new(DemoModel) as Rc<dyn Model>)]),
        Tools::in_application(app.clone()),
        Journal::memory(),
        workload::snapshot(&directory, 0, workload::CODE_LINES[0])?,
    )
    .map_err(failure)?;
    let snapshot = session.client.snapshot().await.map_err(failure)?;
    app.install::<magumu_syntax_engine::Syntax>(
        magumu_syntax_engine::SyntaxInputs {},
    )
    .await?;
    let domain = app.ui_domain().await?;
    require(
        domain.belongs_to(app),
        "renderer UI belongs to another application",
    )?;
    require(
        domain.thread_id() != std::thread::current().id(),
        "renderer UI shares the backend thread",
    )?;
    let render_snapshot = snapshot.clone();
    let collection = domain
        .run(move |local| {
            Box::pin(sample::run(local, render_snapshot, samples))
        })
        .await?;
    progress.publish(collection);
    busy::sample(app, snapshot, samples, progress).await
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

fn finish<T>(result: Result<T>, cleanup: Result<()>) -> Result<T> {
    match (result, cleanup) {
        (Ok(value), Ok(())) => Ok(value),
        (Err(error), Ok(())) | (Ok(_), Err(error)) => Err(error),
        (Err(error), Err(cleanup)) => {
            Err(failure(format!("{error}; cleanup: {cleanup}")))
        }
    }
}
