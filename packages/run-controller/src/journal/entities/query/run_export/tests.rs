use super::*;
use crate::{ExecutionSubject, RequestRecord, Run, Snapshot};

const OWNER: RunPayloadIdentity = RunPayloadIdentity {
    run: 8,
    agent: 1,
    task: 3,
    lease: 7,
};

fn snapshot() -> Snapshot {
    let request = RequestRecord {
        thinking: None,
        parent_request: None,
        failure: None,
        selection: Default::default(),
        context_usage: None,
        usage: None,
        instructions: None,
        finish: None,
        model: "local".into(),
        system_prompt: "request".into(),
        tools: vec![].into(),
        context_revision: 12,
        runtime_context: "环境".into(),
    };
    let run = Run {
        id: OWNER.run,
        agent: OWNER.agent,
        task: OWNER.task,
        subject: ExecutionSubject::Task(OWNER.task),
        lease: OWNER.lease,
        state: RunState::Completed,
        prompt: "🙂\n".repeat(CHUNK_BYTES),
        tools: vec![],
        text: String::new(),
        error: None,
        steps: 1,
        input_tokens: 0,
        output_tokens: 0,
        requests: vec![
            request.clone(),
            RequestRecord {
                context_revision: 13,
                ..request
            },
        ],
    };
    Snapshot {
        sequence: 1,
        next_id: OWNER.run + 1,
        runs: [(OWNER.run, run)].into(),
        ..Default::default()
    }
}

#[test]
fn exact_payload_reads_frozen_versions_without_any_sessions() {
    let dir = tempfile::tempdir().unwrap();
    let (mut journal, _) =
        EntityJournal::open(&dir.path().join("state")).unwrap();
    let old = snapshot();
    journal.commit(&old).unwrap();
    let root = journal.entity_view().unwrap();
    let mut new = old.clone();
    let run = new.runs.get_mut(&OWNER.run).unwrap();
    run.lease += 1;
    run.prompt = "new".into();
    run.requests.clear();
    new.sequence += 1;
    journal.commit(&new).unwrap();

    let prompt = journal
        .export_run_payload(root.clone(), OWNER, RunPayloadPart::Prompt)
        .unwrap();
    assert_eq!(prompt.root, root);
    assert_eq!(prompt.owner, OWNER);
    assert!(
        matches!(prompt.payload, RunPayload::Prompt(text) if text == old.runs[&OWNER.run].prompt)
    );
    let request = journal
        .export_run_payload(root.clone(), OWNER, RunPayloadPart::Request(1))
        .unwrap();
    let RunPayload::Request(1, actual) = request.payload else {
        panic!("wrong request")
    };
    assert_eq!(
        serde_json::to_vec(&actual).unwrap(),
        serde_json::to_vec(&old.runs[&OWNER.run].requests[1]).unwrap()
    );
    assert!(matches!(
        journal.export_run_payload(root, OWNER, RunPayloadPart::Request(2)),
        Err(HistoryError::MissingSource)
    ));
    let new_root = journal.entity_view().unwrap();
    assert!(matches!(
        journal.export_run_payload(
            new_root.clone(),
            OWNER,
            RunPayloadPart::Prompt
        ),
        Err(HistoryError::Conflict)
    ));
    let next = RunPayloadIdentity {
        lease: OWNER.lease + 1,
        ..OWNER
    };
    assert!(matches!(
        journal.export_run_payload(new_root, next, RunPayloadPart::Request(1)),
        Err(HistoryError::SourceDeleted)
    ));
}

#[test]
fn export_rejects_unavailable_roots_corruption_and_oversize_payloads() {
    let dir = tempfile::tempdir().unwrap();
    let (mut journal, _) =
        EntityJournal::open(&dir.path().join("state")).unwrap();
    journal.commit(&snapshot()).unwrap();
    let root = journal.entity_view().unwrap();
    let read =
        |view| journal.export_run_payload(view, OWNER, RunPayloadPart::Prompt);
    let mut forged = root.clone();
    forged.binding[0] ^= 1;
    assert!(matches!(read(forged), Err(HistoryError::InvalidCursor)));

    let connection = journal.connection();
    connection
        .execute(
            "UPDATE entity_version_chunks SET body=CAST('7' AS BLOB)
         WHERE namespace='runs' AND owner='' AND k=?1",
            [OWNER.run.to_string()],
        )
        .unwrap();
    assert!(matches!(
        read(root.clone()),
        Err(HistoryError::StorageCorrupt)
    ));
    connection
        .execute(
            "UPDATE entity_version_chunks SET body=CAST(k AS BLOB)
         WHERE namespace='runs' AND owner='' AND k=?1",
            [OWNER.run.to_string()],
        )
        .unwrap();
    connection
        .execute(
            "UPDATE entity_versions SET bytes=?1
         WHERE namespace='run' AND owner=?2 AND k='prompt'",
            params![RUN_EXPORT_PAYLOAD_BYTES + 1, OWNER.run.to_string()],
        )
        .unwrap();
    assert!(matches!(
        read(root.clone()),
        Err(HistoryError::BudgetExceeded)
    ));
    connection
        .execute(
            "DELETE FROM root_versions WHERE generation=?1",
            [root.generation],
        )
        .unwrap();
    assert!(matches!(read(root), Err(HistoryError::NotDurable)));
}
