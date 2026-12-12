//! Each managed observation owns a fresh Application and a closed-seed copy.
use super::{
    fixture, pages,
    report::{self, Result, Samples, timed_async},
    reset::{self, Seed, Shape},
};
use magumu_run_controller::{
    AgentSettings, Application, Command, DemoModel, Journal, Model, Snapshot,
    Tools, start_in_application,
};
use magumu_session_api::{
    Client,
    components::{entities, history},
    entity_query::EntityView,
    history::*,
};
use std::{collections::BTreeMap, path::Path, rc::Rc};

struct VerifiedStart {
    shape: Shape,
    entities: EntityView,
    history: FrozenView,
    directory: pages::VerifiedDirectory,
}

fn scope() -> HistoryScope {
    HistoryScope {
        project: fixture::PROJECT.into(),
        session: 2,
    }
}

pub async fn sample(
    snapshot: Snapshot,
    directory: &Path,
    scale: usize,
    samples: &mut Samples,
) -> Result<()> {
    sample_mode(snapshot, directory, scale, samples, false).await
}

/// Exercise the same finally path with a deliberate validation assertion.
pub async fn failure_probe(
    snapshot: Snapshot,
    directory: &Path,
    scale: usize,
    samples: &mut Samples,
) -> Result<()> {
    sample_mode(snapshot, directory, scale, samples, true).await
}

async fn sample_mode(
    snapshot: Snapshot,
    directory: &Path,
    scale: usize,
    samples: &mut Samples,
    inject_failure: bool,
) -> Result<()> {
    let seed = Seed::create(directory, &snapshot)?;
    drop(snapshot);
    let mut initial = None;
    let rounds = samples.requested();
    for round in 0..rounds {
        if round % 10 == 0 {
            eprintln!(
                "storage {scale}: isolated managed sample {round}/{rounds}"
            );
        }
        let temporary = tempfile::tempdir_in(directory)?;
        let path = seed.restore(temporary.path())?;
        let result = one_application(
            &path,
            scale,
            samples,
            &mut initial,
            inject_failure,
        )
        .await;
        let closed = reset::closed(&path);
        let removed = temporary.close().map_err(Into::into);
        finish([result, closed, removed])?;
    }
    Ok(())
}

async fn one_application(
    path: &Path,
    scale: usize,
    samples: &mut Samples,
    initial: &mut Option<VerifiedStart>,
    inject_failure: bool,
) -> Result<()> {
    let application = Application::new();
    samples.application_created();
    let mut client = None;
    // Catch before finally so assertions release accepted work and the core.
    let result = report::catch_async(async {
        application.start().await?;
        let (journal, snapshot) = Journal::open(path)?;
        fixture::check(&snapshot, scale)?;
        let started = start_in_application(
            application.clone(),
            AgentSettings::demo(),
            BTreeMap::from([(
                "demo".into(),
                Rc::new(DemoModel) as Rc<dyn Model>,
            )]),
            Tools::in_application(application.clone()),
            journal,
            snapshot,
        )?;
        client = Some(started.client);
        let client = client.as_ref().ok_or("managed client missing")?;
        // Service readiness queues the startup checkpoint, so wait for its receipt.
        let startup = started.runtime.durable_snapshot().await?;
        let durable_sequence = Journal::read_latest(path)?.sequence;
        assert_eq!(durable_sequence, startup.sequence);
        let entities = entities::Client::new(application.clone());
        let history = history::Client::new(application.clone());
        let view = entities.view().await??;
        let frozen = history.latest(scope()).await??;
        let shape = Shape::read(path)?;
        shape.record(scale, samples)?;
        samples.count(
            scale,
            "managed_start_sequence",
            view.sequence.try_into()?,
        );
        if let Some(expected) = initial.as_ref() {
            assert_eq!(shape, expected.shape);
            assert_eq!(view, expected.entities);
            assert_eq!(frozen, expected.history);
        } else {
            let directory =
                pages::verify_directory(&history, &frozen, &startup, scale)
                    .await?;
            pages::verify_entities(&entities, &view, scale).await?;
            *initial = Some(VerifiedStart {
                shape,
                entities: view.clone(),
                history: frozen.clone(),
                directory,
            });
        }
        drop(startup);
        let verified = initial.as_ref().ok_or("verified start missing")?;
        let source_last = pages::observe(
            &history,
            &entities,
            &frozen,
            &view,
            &verified.directory,
            scale,
            samples,
        )
        .await?;
        overview(client, scale, samples).await?;
        checkpoint(client, &entities, path, scale, samples).await?;
        assert!(!inject_failure, "injected managed validation failure");
        assert_eq!(history.latest(scope()).await??, frozen);
        assert_eq!(history.version(frozen, source_last).await??, 1);
        Ok(())
    })
    .await;
    // Both cleanup stages run even when startup, observation or client close fails.
    let client_close = report::catch_async(async {
        if let Some(client) = &client {
            client.shutdown().await?;
        }
        Ok(())
    })
    .await;
    let app_close = report::catch_async(async {
        application.shutdown().await?;
        Ok(())
    })
    .await;
    let endpoints = application.executor().live_endpoints();
    if app_close.is_ok() {
        samples.application_closed(endpoints);
    }
    let endpoint_check = if endpoints == 0 {
        Ok(())
    } else {
        Err(format!("shutdown left {endpoints} live endpoints").into())
    };
    finish([result, client_close, app_close, endpoint_check])?;
    // Reacquire the actual Journal after the managed owner has released its lock.
    let (journal, restored) = Journal::open(path)?;
    fixture::check(&restored, scale)?;
    assert_eq!(restored.supervisors, vec![1]);
    drop(journal);
    Ok(())
}

fn finish(results: impl IntoIterator<Item = Result<()>>) -> Result<()> {
    let errors = results
        .into_iter()
        .filter_map(|r| r.err())
        .map(|error| error.to_string())
        .collect::<Vec<_>>();
    if errors.is_empty() {
        return Ok(());
    }
    Err(errors.join("; ").into())
}

async fn overview(
    client: &Client,
    scale: usize,
    samples: &mut Samples,
) -> Result<()> {
    let (ns, result) = timed_async(client.overview()).await;
    let value = result?;
    assert_eq!(value.agents, 1);
    assert_eq!(value.sessions, 1);
    assert_eq!(value.mail, scale as u64);
    assert_eq!(value.active_runs, 0);
    samples.time(
        scale,
        "overview",
        "public managed RuntimeOverview fixed scalar DTO",
        ns,
    );
    samples.bytes(scale, "overview_json_bytes", fixture::json_bytes(&value)?);
    samples.count(scale, "overview_mail", value.mail.try_into()?);
    Ok(())
}

async fn checkpoint(
    client: &Client,
    entities: &entities::Client,
    path: &Path,
    scale: usize,
    samples: &mut Samples,
) -> Result<()> {
    let before = entities.view().await??;
    let command = Command::SetSupervisor {
        agent: 1,
        enabled: true,
    };
    let (ns, result) = timed_async(client.command(command)).await;
    result?;
    let confirmed = entities.view().await??;
    assert_eq!(confirmed.generation, before.generation + 1);
    assert!(confirmed.sequence > before.sequence);
    let durable = Journal::read_latest(path)?;
    assert_eq!(durable.sequence, confirmed.sequence);
    assert_eq!(durable.supervisors, vec![1]);
    fixture::check(&durable, scale)?;
    samples.time(
        scale,
        "checkpoint_ack",
        "core SetSupervisor(true) through Journal durable acknowledgement",
        ns,
    );
    samples.count(
        scale,
        "checkpoint_generation_delta",
        (confirmed.generation - before.generation).try_into()?,
    );
    samples.count(
        scale,
        "checkpoint_sequence_delta",
        (confirmed.sequence - before.sequence).try_into()?,
    );
    samples.count(scale, "checkpoint_confirmed", 1);
    Ok(())
}
