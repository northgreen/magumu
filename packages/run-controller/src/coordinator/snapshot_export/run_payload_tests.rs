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
        .run_until(check_managed_payload_export())
        .await;
}

async fn check_managed_payload_export() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("journal.jsonl");
    let (mut journal, _) = crate::Journal::open(&path).unwrap();
    let mut captured = capture();
    let session = super::tests::session(4, Vec::new());
    captured.retired_agents.insert(
        OWNER.agent,
        crate::Agent {
            backend: None,
            id: OWNER.agent,
            name: "retired".into(),
            role: "demo".into(),
            model: "demo".into(),
            workspace: temp.path().to_path_buf(),
            session: session.id,
            current: None,
            queue: Vec::new(),
            revision: 1,
            enabled: false,
        },
    );
    captured.sessions.insert(session.id, session);
    let run = captured.runs.get_mut(&ID).unwrap();
    run.prompt = "retired agent prompt".into();
    run.requests = vec![*request(0), *request(1)];
    journal.append(&captured).unwrap();
    drop(journal);

    let (mut journal, mut restored) = crate::Journal::open(&path).unwrap();
    let root = journal.entity_view().unwrap();
    assert!(restored.retired_agents.contains_key(&OWNER.agent));
    let expected = restored.runs[&ID].clone();
    let mut captured = restored.clone();
    let run = restored.runs.get_mut(&ID).unwrap();
    run.prompt = "later prompt".into();
    run.requests.clear();
    restored.sequence += 1;
    journal.append(&restored).unwrap();

    let app = crate::Application::new();
    app.start().await.unwrap();
    let _writer = crate::components::journal::install(&app, journal)
        .await
        .unwrap();
    let host = app.execution_handle().unwrap().local(app.executor());
    let run = captured.runs.get_mut(&ID).unwrap();
    run.prompt.clear();
    run.requests.clear();
    let exported = read(&host, None, async || {
        Ok(ExportCapture {
            snapshot: captured.clone(),
            retained_runs: Some(RetainedRuns {
                root: root.clone(),
                request_counts: BTreeMap::from([(ID, 2)]),
            }),
        })
    })
    .await
    .unwrap();
    let actual = &exported.runs[&ID];
    assert_eq!(actual.prompt, expected.prompt);
    assert_eq!(
        serde_json::to_vec(&actual.requests).unwrap(),
        serde_json::to_vec(&expected.requests).unwrap(),
    );

    let mut invalid_root = root;
    invalid_root.binding[0] ^= 1;
    let failed = read(&host, None, async || {
        Ok(ExportCapture {
            snapshot: captured.clone(),
            retained_runs: Some(RetainedRuns {
                root: invalid_root.clone(),
                request_counts: BTreeMap::from([(ID, 2)]),
            }),
        })
    })
    .await;
    assert!(matches!(
        failed,
        Err(Error::Recovery(crate::RecoveryError::SourceChanged))
    ));
    let without_cold_runs = read(&host, None, async || {
        Ok(ExportCapture {
            snapshot: restored.clone(),
            retained_runs: Some(RetainedRuns {
                root: invalid_root.clone(),
                request_counts: BTreeMap::new(),
            }),
        })
    })
    .await
    .unwrap();
    assert_eq!(without_cold_runs.runs[&ID].prompt, "later prompt");
    app.shutdown().await.unwrap();
    assert_eq!(app.executor().live_endpoints(), 0);
}
