//! Exact retained Run payload export tests.

use super::*;
use crate::{ExecutionSubject, RequestRecord, Run, RunState};

const ID: Id = 7;
const OWNER: RunPayloadIdentity = RunPayloadIdentity {
    run: ID,
    agent: 2,
    task: 3,
    lease: 4,
};

#[tokio::test]
async fn export_hydrates_retained_runs_with_no_retained_sessions() {
    for count in 0..=3 {
        let root = root();
        let reads = std::cell::RefCell::new(Vec::new());
        let exported = assemble(
            async || Ok(vec![]),
            async || {
                hydrate_run_payloads(
                    capture(),
                    &root,
                    &BTreeMap::from([(ID, count)]),
                    async |view, owner, part| {
                        assert_eq!(view, &root);
                        assert_eq!(owner, OWNER);
                        reads.borrow_mut().push(part);
                        Ok(payload(view, part))
                    },
                )
                .await
                .map(Into::into)
            },
            |_| std::future::ready(panic_on_read()),
        )
        .await
        .unwrap()
        .snapshot;
        assert!(exported.sessions.is_empty());
        assert_eq!(exported.sequence, root.sequence + 1);
        let run = &exported.runs[&ID];
        assert_eq!(run.prompt, "retained prompt");
        assert_eq!(run.requests.len(), count);
        for (ordinal, record) in run.requests.iter().enumerate() {
            assert_eq!(record.context_revision, ordinal as u64);
        }
        assert_eq!(exported.runs[&(ID + 1)].prompt, "live prompt");
        let expected: Vec<_> = std::iter::once(RunPayloadPart::Prompt)
            .chain((0..count).map(RunPayloadPart::Request))
            .collect();
        assert_eq!(reads.into_inner(), expected);
    }
}

fn panic_on_read<T>() -> Result<T> {
    panic!("unexpected Journal read")
}

#[tokio::test]
async fn conflicting_capture_fails_before_any_read() {
    let root = root();
    let mut warm = capture();
    warm.runs.get_mut(&ID).unwrap().prompt = "newer body".into();
    let mut missing = capture();
    missing.runs.remove(&ID);
    let mut wrong_id = capture();
    wrong_id.runs.get_mut(&ID).unwrap().id += 1;
    let mut active = capture();
    active.runs.get_mut(&ID).unwrap().state = RunState::Generating;
    let mut earlier = capture();
    earlier.sequence = root.sequence - 1;
    for snapshot in [warm, missing, wrong_id, active, earlier] {
        let result = hydrate_run_payloads(
            snapshot,
            &root,
            &BTreeMap::from([(ID, 0)]),
            async |_, _, _| panic_on_read(),
        )
        .await;
        assert!(matches!(result, Err(Error::InvalidTransition(_))));
    }
}

#[tokio::test]
async fn export_rejects_mixed_root_identity_or_ordinal() {
    let root = root();
    for fault in 0..3 {
        let result = hydrate_run_payloads(
            capture(),
            &root,
            &BTreeMap::from([(ID, 1)]),
            async |view, _, part| {
                let mut reply = payload(view, part);
                if part == RunPayloadPart::Request(0) {
                    match fault {
                        0 => reply.root.binding[0] ^= 1,
                        1 => reply.owner.lease += 1,
                        _ => reply.payload = RunPayload::Request(1, request(1)),
                    }
                }
                Ok(reply)
            },
        )
        .await;
        assert!(matches!(result, Err(Error::Protocol(_))));
    }
}

#[tokio::test]
async fn missing_or_revoked_payload_never_returns_partial_snapshot() {
    let root = root();
    for failure in [
        Error::Unknown("Run request".into()),
        Error::PermissionDenied("revoked".into()),
    ] {
        let result = hydrate_run_payloads(
            capture(),
            &root,
            &BTreeMap::from([(ID, 2)]),
            async |view, _, part| match part {
                RunPayloadPart::Prompt => Ok(payload(view, part)),
                RunPayloadPart::Request(0) => Err(failure.clone()),
                RunPayloadPart::Request(_) => panic!("read after failure"),
            },
        )
        .await;
        assert!(matches!(result, Err(error) if error == failure));
    }
}

fn root() -> EntityView {
    EntityView {
        generation: 5,
        sequence: 10,
        next_id: ID + 1,
        binding: vec![1; 32],
    }
}

fn capture() -> Snapshot {
    let run = Run {
        id: ID,
        agent: OWNER.agent,
        task: OWNER.task,
        subject: ExecutionSubject::Task(OWNER.task),
        lease: OWNER.lease,
        state: RunState::Completed,
        prompt: String::new(),
        tools: vec![],
        text: String::new(),
        error: None,
        steps: 0,
        input_tokens: 0,
        output_tokens: 0,
        requests: vec![],
    };
    let live = Run {
        id: ID + 1,
        prompt: "live prompt".into(),
        ..run.clone()
    };
    Snapshot {
        runs: BTreeMap::from([(ID, run), (live.id, live)]),
        sequence: root().sequence + 1,
        next_id: ID + 2,
        ..Default::default()
    }
}

fn payload(root: &EntityView, part: RunPayloadPart) -> ExactRunPayload {
    let payload = match part {
        RunPayloadPart::Prompt => RunPayload::Prompt("retained prompt".into()),
        RunPayloadPart::Request(ordinal) => {
            RunPayload::Request(ordinal, request(ordinal))
        }
    };
    ExactRunPayload {
        root: root.clone(),
        owner: OWNER,
        payload,
    }
}

fn request(ordinal: usize) -> Box<RequestRecord> {
    Box::new(RequestRecord {
        thinking: None,
        parent_request: ordinal.checked_sub(1),
        failure: None,
        selection: Default::default(),
        context_usage: None,
        usage: None,
        instructions: None,
        finish: None,
        model: "demo".into(),
        system_prompt: "frozen system prompt".into(),
        tools: vec![].into(),
        context_revision: ordinal as u64,
        runtime_context: String::new(),
    })
}

#[tokio::test]
async fn managed_export_reads_payloads_from_captured_root() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for workers in [0, 1] {
                check_managed_payload_export(workers).await;
            }
        })
        .await;
}

const PINNED: Id = ID + 1;
const ACTIVE: Id = ID + 2;

fn seed_retired_runs(path: &std::path::Path) -> Snapshot {
    use magumu_session_api::{
        Execution, Mail, MailDelivery, Task, TaskMetadata, TaskState,
    };
    let (mut journal, _) = crate::Journal::open(path).unwrap();
    let mut snapshot = capture();
    snapshot.next_id = ACTIVE + 2;
    let session = super::tests::session(4, Vec::new());
    snapshot.retired_agents.insert(
        OWNER.agent,
        crate::Agent {
            backend: None,
            id: OWNER.agent,
            name: "retired".into(),
            role: crate::AgentSettings::demo().roles[0].name.clone(),
            model: "demo".into(),
            workspace: path.parent().unwrap().to_path_buf(),
            session: session.id,
            current: None,
            queue: Vec::new(),
            revision: 1,
            enabled: false,
        },
    );
    snapshot.sessions.insert(session.id, session);
    let run = snapshot.runs.get_mut(&ID).unwrap();
    run.prompt = "退役 Agent prompt\n\0".into();
    run.requests = vec![*request(0), *request(1)];
    let active = Run {
        id: ACTIVE,
        state: RunState::Generating,
        prompt: "active prompt".into(),
        ..run.clone()
    };
    snapshot.runs.insert(ACTIVE, active);
    snapshot.runs.get_mut(&PINNED).unwrap().requests = vec![*request(0)];
    let task = ACTIVE + 1;
    snapshot.tasks.insert(
        task,
        Task {
            budget: Default::default(),
            usage: Default::default(),
            completion: None,
            execution: Execution {
                blocks: vec![],
                id: task,
                title: "authority pin".into(),
                assigned: None,
                state: TaskState::Paused,
                revision: 0,
                lease: 0,
                attempts: vec![],
                result: None,
                error: None,
                authority: None,
                ceiling: None,
                handoff_ceilings: BTreeMap::new(),
            },
            acceptance: String::new(),
            parent: None,
            dependencies: vec![],
        },
    );
    let mut source_task = snapshot.tasks[&task].clone();
    source_task.execution.id = OWNER.task;
    source_task.execution.title = "source execution".into();
    snapshot.tasks.insert(OWNER.task, source_task);
    snapshot.task_metadata.insert(
        task,
        TaskMetadata {
            delegated_from: Some(PINNED),
            ..Default::default()
        },
    );
    snapshot.mail.push(Mail {
        id: 5,
        from: OWNER.agent,
        to: OWNER.agent,
        task: None,
        reply_to: None,
        text: "delivered".into(),
        delivery: MailDelivery::Delivered {
            run: ID,
            request_index: Some(1),
        },
    });
    journal.append(&snapshot).unwrap();
    snapshot
}

async fn check_managed_payload_export(workers: usize) {
    use crate::{
        AgentSettings, Application, DemoModel, Journal, JournalStartup, Model,
        Tools,
    };
    use magumu_session_api::components::tui_refresh::{
        INTERFACE, TuiRefreshClient,
    };
    use std::rc::Rc;

    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("journal.jsonl");
    let original = seed_retired_runs(&path);
    let startup = JournalStartup::open_referenced(&path).unwrap();
    let startup_generation = Journal::durable_generation(&path).unwrap();
    let app = Application::new();
    app.start().await.unwrap();
    if workers > 0 {
        app.configure_execution(composition_host::ExecutionSettings {
            workers,
            ..Default::default()
        })
        .await
        .unwrap();
    }
    let (started, hold) = crate::start_recovered_for_initialization(
        app.clone(),
        AgentSettings::demo(),
        BTreeMap::from([("demo".into(), Rc::new(DemoModel) as Rc<dyn Model>)]),
        Tools::in_application(app.clone()),
        startup,
        None,
    )
    .unwrap();
    hold.release().await.unwrap();
    let scope = app
        .scope_root(
            "cold-run-display.test",
            vec![
                INTERFACE.into(),
                magumu_session_api::control::INTERFACE.into(),
            ],
        )
        .await
        .unwrap();
    let refresh_object = scope.require(INTERFACE).await.unwrap();
    let refresh =
        TuiRefreshClient::new(refresh_object.clone(), scope.context()).unwrap();
    let display = refresh.refresh().await.unwrap().unwrap();
    assert!(display.runs[&ID].prompt.is_empty());
    assert!(display.runs[&ID].requests.is_empty());
    assert_eq!(display.runs[&ACTIVE].state, RunState::Interrupted);
    let exported = started.client.snapshot().await.unwrap();
    for id in [ID, ACTIVE, PINNED] {
        assert!(display.runs[&id].prompt.is_empty());
        if id != ID {
            assert_eq!(
                serde_json::to_vec(&display.runs[&id].requests).unwrap(),
                serde_json::to_vec(&original.runs[&id].requests).unwrap(),
            );
        }
        let exact = refresh.run(display.sequence, id).await.unwrap().unwrap();
        assert_payload_bytes(&exact, &original.runs[&id]);
        assert_eq!(
            serde_json::to_vec(&exact).unwrap(),
            serde_json::to_vec(&exported.runs[&id]).unwrap(),
        );
    }
    assert!(matches!(
        refresh.run(display.sequence.wrapping_add(1), ID).await.unwrap(),
        Err(Error::Conflict { actual, .. }) if actual == display.sequence
    ));
    let grant = composition_compat::CapabilityGrant::default();
    let caller = scope.context();
    let guarded = caller.interfaces().guarded(grant.clone()).unwrap();
    let guarded_refresh =
        TuiRefreshClient::new(refresh_object, caller.with_interfaces(guarded))
            .unwrap();
    grant.revoke();
    assert!(matches!(
        guarded_refresh.run(display.sequence, ID).await,
        Err(composition_compat::Error::CapabilityRevoked)
    ));
    drop(guarded_refresh);
    drop(refresh);
    let confirmed = started.runtime.durable_snapshot().await.unwrap();
    let durable = Journal::read_latest(&path).unwrap();
    assert_eq!(confirmed.sequence, durable.sequence);
    assert!(Journal::durable_generation(&path).unwrap() > startup_generation);
    assert_payload_bytes(&confirmed.runs[&ID], &original.runs[&ID]);
    assert_payload_bytes(&durable.runs[&ID], &original.runs[&ID]);
    scope.close().await.unwrap();
    app.shutdown().await.unwrap();
    assert_eq!(app.executor().live_endpoints(), 0);
}

fn assert_payload_bytes(actual: &Run, expected: &Run) {
    assert_eq!(actual.prompt.as_bytes(), expected.prompt.as_bytes());
    assert_eq!(
        serde_json::to_vec(&actual.requests).unwrap(),
        serde_json::to_vec(&expected.requests).unwrap()
    );
}
