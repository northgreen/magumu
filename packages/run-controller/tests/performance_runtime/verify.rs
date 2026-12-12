//! 样本身份、事实顺序、终态和恢复校验。
use super::fixture::Fixture;
use super::observe::Observer;
use super::producer::{BURST, CHUNK, FINAL, PROOF, call_id};
use super::report::{BenchResult, Report, require};
use magumu_context::{RecoveryStateExt, SessionContextExt};
use magumu_run_controller::*;
use serde_json::json;
use std::time::Instant;

#[derive(Clone)]
pub(super) struct Submitted {
    pub task: Id,
    pub agent: Id,
    pub started: Instant,
    pub terminal: Option<Instant>,
    pub durable_confirmed: Option<Instant>,
    pub terminal_sequence: Option<u64>,
    pub run: Option<Id>,
    pub lease: Option<u64>,
    pub session: Option<Id>,
    pub sources: Vec<SourceRef>,
    pub terminal_events_skipped: u64,
}

/// One sample's observation context; timings stay per Run.
pub(super) struct Context<'a> {
    pub prefix: &'a str,
    pub parallel: bool,
    pub cancelled: bool,
}

pub(super) fn sample(
    fixture: &Fixture,
    observer: &Observer,
    sample: &mut Submitted,
    durable: &Snapshot,
    context: Context<'_>,
    report: &mut Report,
) -> BenchResult<()> {
    let Context {
        prefix,
        parallel,
        cancelled,
    } = context;
    let task = &durable.tasks[&sample.task];
    require(task.assigned == Some(sample.agent), "Task assigned Agent")?;
    require(task.attempts.len() == 1, "one Run per submitted Task")?;
    let run = &durable.runs[&task.attempts[0]];
    sample.run = Some(run.id);
    sample.lease = Some(run.lease);
    sample.session = Some(durable.agents[&sample.agent].session);
    identity(durable, sample, cancelled)?;
    require(
        sample
            .terminal_sequence
            .is_some_and(|sequence| sequence <= durable.sequence),
        "terminal checkpoint sequence precedes post-measurement verification",
    )?;
    sample.sources = sources(durable, sample)?;
    let facts = observer.facts(run.id)?;
    let runs = fixture.shared.runs.borrow();
    let observed = runs.get(&run.id).ok_or("sample: observed Run missing")?;
    super::concurrency::verify(&runs, observed, fixture.agents.len())?;
    report.quantity(
        &format!("{prefix}.verified_simultaneous_agents"),
        "count",
        fixture.agents.len() as u64,
    );
    report.quantity(
        &format!("{prefix}.terminal_watcher_events_skipped"),
        "count",
        sample.terminal_events_skipped,
    );
    report.quantity(
        &format!("{prefix}.initial_request_messages"),
        "count",
        observed.input_messages as u64,
    );
    report.quantity(
        &format!("{prefix}.initial_request_encoded_bytes"),
        "bytes",
        observed.input_bytes as u64,
    );
    require(
        observed.audit.run == sample.run
            && observed.audit.task == Some(sample.task)
            && observed.audit.agent == Some(sample.agent)
            && observed.audit.session == sample.session,
        "request audit Run/Task/Agent/Session",
    )?;
    let kinds: Vec<_> = facts.iter().map(|fact| fact.kind).collect();
    require(
        kinds
            == if cancelled {
                vec![0, 1, 2, 3]
            } else {
                vec![0, 1, 2, 0, 1, 2, 3]
            },
        "exact admitted/model/tool/Drained checkpoint fact order",
    )?;
    require(
        observed.requests.len() == if cancelled { 1 } else { 2 },
        "exact real model request count",
    )?;
    require(
        run.requests.len() == observed.requests.len(),
        "durable request count matches provider admission",
    )?;
    require(
        observed.tools.len() == if cancelled && !parallel { 1 } else { 2 },
        "accepted tool batch count",
    )?;
    require(
        observed.model_pressure.full > 0,
        "model producer encountered real bounded-channel backpressure",
    )?;
    if !cancelled || parallel {
        let first = &observed.tools[&call_id(run.id, 0)];
        let second = &observed.tools[&call_id(run.id, 1)];
        let returned = first.returned.ok_or("first tool return missing")?;
        require(
            if parallel {
                second.at < returned
            } else {
                returned <= second.at
            },
            "actual parallel overlap or serial return-before-start",
        )?;
    }
    let first = observed.first_chunk.ok_or("first model chunk missing")?;
    report.time(
        &format!("{prefix}.submit_to_request_admission"),
        sample.started,
        observed.requests[0],
    )?;
    report.time(
        &format!("{prefix}.first_chunk_to_public_observer"),
        first,
        observer.first_text(run.id)?,
    )?;
    let prefix_text = CHUNK.repeat(BURST);
    let expected_text = if cancelled {
        prefix_text
    } else {
        format!("{prefix_text}{FINAL}")
    };
    require(
        observer.text(run.id)? == expected_text,
        "public observer receives complete ordered model output",
    )?;
    require(
        run.text == expected_text,
        "durable model output matches observer",
    )?;
    pressure(report, prefix, "model", &observed.model_pressure);
    let batch_confirmed = facts[2].at;
    let mut last_return = None;
    let mut calls = Vec::new();
    for (id, tool) in &observed.tools {
        require(
            tool.pressure.full > 0,
            "tool producer encountered real bounded-channel backpressure",
        )?;
        require(
            tool.task == sample.task
                && tool.agent == sample.agent
                && tool.subject == ExecutionSubject::Task(sample.task),
            "tool invocation owner matches task and subject",
        )?;
        let returned = tool.returned.ok_or("accepted tool did not return")?;
        last_return = Some(
            last_return.map_or(returned, |prior: Instant| prior.max(returned)),
        );
        report.time(
            &format!("{prefix}.tool_return_to_batch_checkpoint"),
            returned,
            batch_confirmed,
        )?;
        pressure(report, prefix, "tool", &tool.pressure);
        if cancelled {
            let requested =
                observed.cancel_requested.ok_or("cancel not submitted")?;
            let received =
                tool.cancellation.ok_or("tool missed cancellation")?;
            let released = tool.released.ok_or("tool release missing")?;
            report.time(
                &format!("{prefix}.cancel_submit_to_tool_observed"),
                requested,
                received,
            )?;
            report.time(
                &format!("{prefix}.cancel_observed_to_release"),
                received,
                released,
            )?;
            report.time(
                &format!("{prefix}.release_to_real_tool_return"),
                released,
                returned,
            )?;
            report.time(
                &format!("{prefix}.release_to_drained"),
                released,
                facts.last().unwrap().at,
            )?;
        }
        verify_tool(durable, run.id, sample.agent, id, cancelled)?;
        calls.push(id.clone());
    }
    let returned = last_return.ok_or("tool return missing")?;
    report.time(
        &format!("{prefix}.last_tool_return_to_drained"),
        returned,
        facts.last().unwrap().at,
    )?;
    report.time(
        &format!("{prefix}.drained_to_public_terminal"),
        facts.last().unwrap().at,
        sample.terminal.ok_or("terminal observation missing")?,
    )?;
    if !cancelled {
        report.time(
            &format!("{prefix}.tool_return_to_next_model_request"),
            returned,
            observed.requests[1],
        )?;
        report.time(
            &format!("{prefix}.checkpoint_to_next_model_request"),
            batch_confirmed,
            observed.requests[1],
        )?;
    }
    report.time(
        &format!("{prefix}.public_terminal_to_durable_confirmation"),
        sample.terminal.ok_or("public terminal missing")?,
        sample
            .durable_confirmed
            .ok_or("durable confirmation missing")?,
    )?;
    report.evidence.push(json!({
        "sample_index": report.evidence.len(),
        "workload": prefix, "run": run.id, "task": sample.task,
        "agent": sample.agent, "lease": run.lease, "session": sample.session,
        "subject": run.subject, "calls": calls, "facts": kinds,
        "terminal": task.state, "sources": sample.sources,
        "terminal_durable_sequence": sample.terminal_sequence,
        "initial_request_messages": observed.input_messages,
        "initial_request_encoded_bytes": observed.input_bytes,
    }));
    Ok(())
}

fn pressure(
    report: &mut Report,
    prefix: &str,
    name: &str,
    pressure: &super::producer::Pressure,
) {
    report.quantity(
        &format!("{prefix}.{name}_sender_queue_peak"),
        "count",
        pressure.peak as u64,
    );
    report.quantity(
        &format!("{prefix}.{name}_sender_full_count"),
        "count",
        pressure.full as u64,
    );
    // 总和来自实际 Full 后 send 的单调时钟等待，无注入暂停。
    report
        .times
        .entry(format!("{prefix}.{name}_sender_blocked_ns"))
        .or_default()
        .push(pressure.blocked_ns);
}

fn verify_tool(
    snapshot: &Snapshot,
    run: Id,
    agent: Id,
    id: &str,
    cancelled: bool,
) -> BenchResult<()> {
    require((0..2).any(|slot| id == call_id(run, slot)), "exact callID")?;
    let tools: Vec<_> = snapshot
        .tools
        .iter()
        .filter(|tool| tool.run == run && tool.id == id)
        .collect();
    require(tools.len() == 1, "one durable tool per Run/callID")?;
    let tool = tools[0];
    require(
        tool.agent == agent
            && tool.tool_generation > 0
            && tool.finished_ms.is_some(),
        "durable tool owner/generation/return",
    )?;
    if cancelled {
        require(
            tool.error == Some(Error::Cancelled) && tool.state == "cancelled",
            "explicit Cancelled tool",
        )?;
    } else {
        require(
            tool.state == "completed" && tool.error.is_none(),
            "successful tool terminal",
        )?;
        let output = tool.output.as_ref().ok_or("tool result missing")?;
        require(
            output["text"] == PROOF && output["call"] == id,
            "durable tool exact result",
        )?;
    }
    Ok(())
}

fn identity(
    snapshot: &Snapshot,
    sample: &Submitted,
    cancelled: bool,
) -> BenchResult<()> {
    let task = snapshot.tasks.get(&sample.task).ok_or("Task missing")?;
    let run = snapshot
        .runs
        .get(&sample.run.ok_or("Run not frozen")?)
        .ok_or("Run missing")?;
    require(
        run.task == sample.task
            && run.agent == sample.agent
            && run.subject == ExecutionSubject::Task(sample.task)
            && Some(run.lease) == sample.lease
            && run.lease == task.lease,
        "Run/Task/Agent/subject/lease identity",
    )?;
    let expected = if cancelled {
        TaskState::Cancelled
    } else {
        TaskState::Completed
    };
    require(task.state == expected, "exact durable Task terminal")?;
    require(
        run.state
            == if cancelled {
                RunState::Cancelled
            } else {
                RunState::Completed
            },
        "exact durable Run terminal",
    )?;
    require(
        run.error
            == if cancelled {
                Some(Error::Cancelled)
            } else {
                None
            },
        "explicit Run terminal error",
    )?;
    let session = snapshot
        .sessions
        .get(&sample.session.ok_or("Session absent")?)
        .ok_or("Session missing")?;
    for message in session.messages.iter().filter(|m| m.run == Some(run.id)) {
        if message.role == "tool" {
            require(message.call_id.is_some(), "source callID preserved")?;
        }
    }
    Ok(())
}

pub(super) fn restored(
    snapshot: &Snapshot,
    samples: &[Submitted],
    cancelled: bool,
) -> BenchResult<()> {
    for sample in samples {
        identity(snapshot, sample, cancelled)?;
        require(
            sources(snapshot, sample)? == sample.sources,
            "reopened stable source/callID/digest identity",
        )?;
    }
    Ok(())
}

fn sources(
    snapshot: &Snapshot,
    sample: &Submitted,
) -> BenchResult<Vec<SourceRef>> {
    let mut session =
        snapshot.sessions[&sample.session.ok_or("Session absent")?].clone();
    session
        .synchronize_context()
        .map_err(|e| format!("source.sync: {e:?}"))?;
    let mut result = Vec::new();
    for (ordinal, message) in session.messages.iter().enumerate() {
        if message.run != sample.run || message.role != "tool" {
            continue;
        }
        let source = session
            .recovery
            .sources
            .iter()
            .find(|entry| entry.ordinal == ordinal)
            .ok_or("tool source entry missing")?;
        let call = source
            .reference
            .call
            .as_ref()
            .ok_or("tool source call anchor missing")?;
        require(
            source.reference.session == session.id
                && message.call_id.as_deref()
                    == Some(call.provider_id.as_str()),
            "tool source Session and provider callID",
        )?;
        require(
            session
                .recovery
                .locate(&source.reference, &session.messages)
                .map_err(|e| format!("source.locate: {e:?}"))?
                == ordinal,
            "source digest resolves exact original ordinal",
        )?;
        let owner = session
            .recovery
            .sources
            .iter()
            .find(|entry| entry.reference.message == call.owner)
            .ok_or("source call owner missing")?;
        let assistant = &session.messages[owner.ordinal];
        require(
            assistant.run == sample.run
                && assistant
                    .calls
                    .get(call.slot)
                    .is_some_and(|tool| tool.id == call.provider_id),
            "stable source owner/slot/Run/callID",
        )?;
        result.push(source.reference.clone());
    }
    require(
        result.len() >= 2,
        "all issued calls have durable source results",
    )?;
    Ok(result)
}
