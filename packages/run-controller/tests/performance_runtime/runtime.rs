//! 每批空历史夹具；逐 Run 观测公开终态和 SQLite 持久终态。
use super::fixture::Fixture;
use super::observe::Observer;
use super::report::{BenchResult, Report, Settings, require};
use super::verify::{self, Submitted};
use futures_util::{FutureExt, future::try_join_all};
use magumu_run_controller::*;
use serde_json::json;
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;
use tracing_subscriber::prelude::*;

pub(super) async fn collect(
    settings: &Settings,
    agents: usize,
    parallel: bool,
    cancelled: bool,
    report: &mut Report,
) -> BenchResult<()> {
    let prefix = format!(
        "runtime.a{agents}.{}.{}",
        if parallel { "parallel" } else { "serial" },
        if cancelled { "cancel" } else { "complete" }
    );
    let batches = settings.samples.div_ceil(agents);
    for batch in 0..batches {
        if batch % 10 == 0 {
            eprintln!("{prefix}: independent batch {batch}/{batches}");
        }
        collect_batch(agents, parallel, cancelled, &prefix, report).await?;
    }
    report.workloads.push(json!({
        "id": prefix, "agents": agents, "requested_samples": settings.samples,
        "actual_samples": batches * agents, "batches": batches,
        "suite_mode": settings.mode, "fixture_policy": "fresh_each_batch",
        "initial_history_messages_per_agent": 0,
        "initial_tasks": 0, "initial_runs": 0,
        "proof_file_bytes": super::producer::PROOF.len(),
        "tools_per_request": 2, "model_chunks": super::producer::BURST,
        "tool_progress_chunks": super::producer::BURST,
        "provider": "fixed_local_managed_Model", "storage": "isolated_SQLite",
        "injected_sleep_ns": 0, "parallel_tools": parallel,
        "cancelled": cancelled,
        "concurrency": "all_agents_model_and_first_tool_rendezvous",
        "terminal_observation": "per_run_public_then_SQLite_read_latest",
        "accept_policy": "after_all_terminal_measurements",
    }));
    Ok(())
}

pub(super) async fn collect_batch(
    agents: usize,
    parallel: bool,
    cancelled: bool,
    prefix: &str,
    report: &mut Report,
) -> BenchResult<()> {
    let observer = Observer::default();
    let subscriber = tracing_subscriber::registry().with(observer.clone());
    let _guard = tracing::subscriber::set_default(subscriber);
    // 构造与服务就绪均位于提交计时之外。
    let fixture = Fixture::open(agents, parallel, cancelled).await?;
    let stop = CancellationToken::new();
    let listener = observer.listen(&fixture.client, stop.clone());
    let result = std::panic::AssertUnwindSafe(tokio::time::timeout(
        Duration::from_secs(60),
        measure(&fixture, &observer, prefix, parallel, cancelled, report),
    ))
    .catch_unwind()
    .await;
    let timeout_state = result
        .as_ref()
        .ok()
        .filter(|result| result.is_err())
        .map(|_| {
            fixture
                .shared
                .runs
                .borrow()
                .iter()
                .map(|(run, state)| {
                    let tools = state
                        .tools
                        .values()
                        .map(|t| (t.ready, t.returned.is_some()))
                        .collect::<Vec<_>>();
                    (
                        *run,
                        state.requests.len(),
                        state.cancel_requested.is_some(),
                        tools,
                    )
                })
                .collect::<Vec<_>>()
        });
    let restored = fixture.close().await;
    if let Some(state) = timeout_state {
        eprintln!("{prefix}: timeout Run/request/cancel/tool states {state:?}");
    }
    stop.cancel();
    listener.await.map_err(|e| format!("observer.join: {e}"))?;
    let restored = restored?;
    let expected = result
        .map_err(|_| format!("{prefix}: producer panic"))?
        .map_err(|_| format!("{prefix}: batch timeout"))??;
    verify::restored(&restored, &expected, cancelled)
}

async fn measure(
    fixture: &Fixture,
    observer: &Observer,
    prefix: &str,
    parallel: bool,
    cancelled: bool,
    report: &mut Report,
) -> BenchResult<Vec<Submitted>> {
    let initial = fixture
        .runtime
        .durable_snapshot()
        .await
        .map_err(|e| format!("initial.snapshot: {e}"))?;
    require(
        initial.tasks.is_empty()
            && initial.runs.is_empty()
            && initial
                .sessions
                .values()
                .all(|session| session.messages.is_empty()),
        "every batch begins with zero tasks, runs and history",
    )?;
    // 同时提交和独立观察；首个模型握手不会阻挡其余 StartTask。
    let submissions = try_join_all(
        fixture
            .agents
            .iter()
            .map(|&agent| submit_and_observe(fixture, agent, cancelled)),
    );
    let cancel = async {
        if cancelled {
            cancel_batch(fixture, parallel).await?;
        }
        Ok::<_, String>(())
    };
    let (mut submitted, ()) = tokio::try_join!(submissions, cancel)?;
    if !cancelled {
        accept(fixture, &submitted).await?;
    }
    // 验收结果仅用于正确性，所有计时点已按 Run 分别冻结。
    let durable = fixture
        .runtime
        .durable_snapshot()
        .await
        .map_err(|e| format!("verification.snapshot: {e}"))?;
    for sample in &mut submitted {
        verify::sample(
            fixture,
            observer,
            sample,
            &durable,
            verify::Context {
                prefix,
                parallel,
                cancelled,
            },
            report,
        )?;
    }
    Ok(submitted)
}

async fn submit_and_observe(
    fixture: &Fixture,
    agent: Id,
    cancelled: bool,
) -> BenchResult<Submitted> {
    let mut events = fixture.client.subscribe();
    let started = Instant::now();
    let task = fixture
        .client
        .command(Command::StartTask {
            agent,
            title: "runtime fixed empty-history input".into(),
            acceptance: "paired file proof and explicit completion".into(),
            budget: TaskBudget::default(),
            blocks: vec![],
        })
        .await
        .map_err(|e| format!("submit: {e}"))?;
    let mut sample = Submitted {
        task,
        agent,
        started,
        terminal: None,
        durable_confirmed: None,
        terminal_sequence: None,
        run: None,
        lease: None,
        session: None,
        sources: vec![],
        terminal_events_skipped: 0,
    };
    loop {
        let snapshot = fixture
            .client
            .snapshot()
            .await
            .map_err(|e| format!("terminal.snapshot: {e}"))?;
        if terminal(&snapshot, task, cancelled) {
            sample.terminal.get_or_insert_with(Instant::now);
            let path = fixture.root.path().join("journal");
            let persisted = tokio::task::spawn_blocking(move || {
                Journal::read_latest(&path)
            })
            .await
            .map_err(|e| format!("terminal.read.join: {e}"))?
            .map_err(|e| format!("terminal.read: {e}"))?;
            if terminal(&persisted, task, cancelled) {
                sample.durable_confirmed = Some(Instant::now());
                sample.terminal_sequence = Some(persisted.sequence);
                return Ok(sample);
            }
        }
        if let Some(task) = snapshot.tasks.get(&task)
            && matches!(task.state, TaskState::Failed | TaskState::Interrupted)
        {
            return Err(format!("terminal.task.{}: {:?}", task.id, task.error));
        }
        loop {
            match tokio::time::timeout(Duration::from_millis(10), events.recv())
                .await
            {
                Ok(Ok(event)) if matches!(event.kind, EventKind::Changed) => {
                    break;
                }
                Ok(Ok(event)) if matches!(event.kind, EventKind::Closed) => {
                    return Err("terminal.events: closed".into());
                }
                Ok(Ok(_)) => {}
                Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(
                    count,
                ))) => {
                    sample.terminal_events_skipped += count;
                    break;
                }
                Ok(Err(error)) => {
                    return Err(format!("terminal.events: {error}"));
                }
                // The last durable confirmation may follow the last invalidation.
                Err(_) => break,
            }
        }
    }
}

fn terminal(snapshot: &Snapshot, task: Id, cancelled: bool) -> bool {
    let Some(task) = snapshot.tasks.get(&task) else {
        return false;
    };
    let expected = if cancelled {
        TaskState::Cancelled
    } else {
        TaskState::AwaitingReview
    };
    task.state == expected
        && task
            .attempts
            .last()
            .and_then(|id| snapshot.runs.get(id))
            .is_some_and(|run| {
                run.state
                    == if cancelled {
                        RunState::Cancelled
                    } else {
                        RunState::Completed
                    }
            })
}

async fn cancel_batch(fixture: &Fixture, parallel: bool) -> BenchResult<()> {
    let expected_tools = if parallel { 2 } else { 1 };
    loop {
        fixture.shared.changed.notified().await;
        let runs = fixture.shared.runs.borrow();
        let ready = runs.len() == fixture.agents.len()
            && runs.values().all(|run| {
                run.tools.len() == expected_tools
                    && run.tools.values().all(|tool| tool.ready)
            });
        drop(runs);
        if ready {
            break;
        }
    }
    let commands: Vec<_> = fixture
        .shared
        .runs
        .borrow()
        .iter()
        .map(|(&run, record)| (run, record.audit.task.unwrap()))
        .collect();
    let snapshot =
        fixture.client.snapshot().await.map_err(|e| e.to_string())?;
    try_join_all(commands.into_iter().map(|(run, task)| {
        let snapshot = &snapshot;
        async move {
            fixture
                .shared
                .runs
                .borrow_mut()
                .get_mut(&run)
                .unwrap()
                .cancel_requested = Some(Instant::now());
            fixture
                .client
                .command(Command::Cancel {
                    task,
                    revision: snapshot.tasks[&task].revision,
                    cascade: false,
                })
                .await
                .map_err(|e| format!("cancel: {e}"))?;
            Ok::<_, String>(())
        }
    }))
    .await?;
    Ok(())
}

async fn accept(fixture: &Fixture, submitted: &[Submitted]) -> BenchResult<()> {
    let snapshot =
        fixture.client.snapshot().await.map_err(|e| e.to_string())?;
    for sample in submitted {
        fixture
            .client
            .command(Command::Accept {
                task: sample.task,
                revision: snapshot.tasks[&sample.task].revision,
            })
            .await
            .map_err(|e| format!("task.accept: {e}"))?;
    }
    Ok(())
}
