use std::collections::BTreeMap;

use composition_compat::{GuestContext, Object};
use composition_host::LocalHost;
use magumu_session_api::RecoveryError;
use magumu_session_api::components::tui_refresh;
use magumu_session_api::control::INTERFACE;
use magumu_session_api::entity_query::EntityView;

use super::snapshot_export::{RetainedRuns, hydrate_run};
use crate::components::journal::session_load::{
    EXPORT, RetainedSessions, export_bridge,
};
use crate::{Error, Id, Result, Run, RunState, Snapshot};

pub(crate) struct RunCapture {
    run: Run,
    retained: Option<(EntityView, usize)>,
}

pub(super) fn capture(
    snapshot: &Snapshot,
    retained: Option<&RetainedRuns>,
    sequence: u64,
    id: Id,
) -> Result<RunCapture> {
    if snapshot.sequence != sequence {
        return Err(Error::Conflict {
            expected: sequence,
            actual: snapshot.sequence,
        });
    }
    let run = snapshot
        .runs
        .get(&id)
        .ok_or_else(|| Error::Unknown("run".into()))?;
    if run.id != id {
        return Err(source_changed());
    }
    let retained = retained
        .and_then(|runs| {
            runs.request_counts.get(&id).map(|&count| (runs, count))
        })
        .map(|(runs, count)| retained_root(snapshot, run, runs, count))
        .transpose()?;
    Ok(RunCapture {
        run: run.clone(),
        retained,
    })
}

fn retained_root(
    snapshot: &Snapshot,
    run: &Run,
    runs: &RetainedRuns,
    count: usize,
) -> Result<(EntityView, usize)> {
    let root = &runs.root;
    if root.sequence > snapshot.sequence
        || root.next_id > snapshot.next_id
        || run.id >= root.next_id
        || !run.prompt.is_empty()
        || !run.requests.is_empty()
        || !matches!(
            run.state,
            RunState::Completed
                | RunState::Cancelled
                | RunState::Failed
                | RunState::Interrupted
        )
    {
        return Err(source_changed());
    }
    Ok((root.clone(), count))
}

/// Actually resolve the caller's coordinator grant before taking an Actor capture.
/// The same grant and activation must still be live when the Run is released.
pub(crate) async fn read(
    host: &LocalHost,
    owner: &GuestContext,
    caller: &GuestContext,
    capture: impl AsyncFnOnce() -> Result<RunCapture>,
) -> composition_compat::Result<Result<Run>> {
    let coordinator = caller.require_object(INTERFACE).await?;
    let refresh = caller.require_object(tui_refresh::INTERFACE).await?;
    if refresh.owner_identity() != coordinator.owner_identity()
        || !refresh.shares_origin(&coordinator)
    {
        return Err(composition_core::Error::TargetChanged.into());
    }
    check_caller(caller, &coordinator, &refresh).await?;
    let result = async {
        let capture = capture().await?;
        hydrate(host, owner, capture).await
    }
    .await;
    check_caller(caller, &coordinator, &refresh).await?;
    Ok(result)
}

async fn check_caller(
    caller: &GuestContext,
    coordinator: &Object,
    refresh: &Object,
) -> composition_compat::Result<()> {
    let _caller = caller.core_owner().pin_live().await?;
    let _target = coordinator.pin_live_owner().await?;
    caller.interfaces().check_grants()?;
    coordinator.check_grants()?;
    refresh.check_grants()
}

async fn hydrate(
    host: &LocalHost,
    owner: &GuestContext,
    capture: RunCapture,
) -> Result<Run> {
    let RunCapture { mut run, retained } = capture;
    let Some((root, count)) = retained else {
        return Ok(run);
    };
    let scope = host
        .scope_in(owner, "coordinator.tui.run", vec![EXPORT.into()])
        .await
        .map_err(export_bridge)?;
    let result = async {
        let context = scope.context();
        let reader = RetainedSessions::bind(context.clone()).await?;
        hydrate_run(&mut run, &root, count, async |view, identity, part| {
            reader.load_run_payload(view, identity, part).await
        })
        .await?;
        context.interfaces().check_grants().map_err(export_bridge)
    }
    .await;
    let cleanup = scope.close().await.map_err(export_bridge);
    result.and(cleanup)?;
    Ok(run)
}

fn source_changed() -> Error {
    Error::Recovery(RecoveryError::SourceChanged)
}

pub(super) fn display_runs(runs: &BTreeMap<Id, Run>) -> BTreeMap<Id, Run> {
    runs.iter()
        .map(|(&id, run)| (id, display_run(run)))
        .collect()
}

fn display_run(run: &Run) -> Run {
    let Run {
        id,
        agent,
        task,
        subject,
        lease,
        state,
        prompt: _,
        tools,
        text,
        error,
        steps,
        input_tokens,
        output_tokens,
        requests,
    } = run;
    Run {
        id: *id,
        agent: *agent,
        task: *task,
        subject: *subject,
        lease: *lease,
        state: state.clone(),
        prompt: String::new(),
        tools: tools.clone(),
        text: text.clone(),
        error: error.clone(),
        steps: *steps,
        input_tokens: *input_tokens,
        output_tokens: *output_tokens,
        requests: requests.clone(),
    }
}
