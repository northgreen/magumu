use magumu_run_controller::Journal;
use magumu_session_api::{Message, Session, history::CommitReceipt};
use rusqlite::{Connection, params};
use std::{path::Path, process::Command};

#[test]
fn repair_archive_command_restores_an_existing_offline_gap() {
    let temp = tempfile::tempdir().unwrap();
    let journal = temp.path().join("journal.jsonl");
    let source_path = temp.path().join("source.json");
    let (source, previous_waterline) = create_gap(&journal);
    assert!(Journal::open(&journal).is_err());
    std::fs::write(&source_path, serde_json::to_vec(&source).unwrap()).unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_magumu"))
        .arg("repair-archive")
        .arg(&journal)
        .arg("1")
        .arg(&source_path)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let receipt: CommitReceipt =
        serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(receipt.scope.project, source.project.id);
    assert_eq!(receipt.scope.session, source.session);
    assert!(receipt.durable_waterline > previous_waterline);
    let (_, snapshot) = Journal::open(&journal).unwrap();
    assert_eq!(
        snapshot.sessions[&source.session].recovery.sources[1].reference,
        source
    );
}

fn create_gap(path: &Path) -> (magumu_session_api::SourceRef, u64) {
    let (mut journal, mut snapshot) = Journal::open(path).unwrap();
    let mut session = Session {
        id: 1,
        messages: vec![
            Message::text("user", "first"),
            Message::text("assistant", "missing"),
            Message::text("user", "third"),
        ],
        recovery: Default::default(),
        summaries: vec![],
        context_tokens: 0,
        context_revision: 0,
    };
    session.recovery.project.id = "archive-cli".into();
    magumu_context::synchronize(&mut session).unwrap();
    let source = session.recovery.sources[1].reference.clone();
    snapshot.next_id = 2;
    snapshot.sessions.insert(session.id, session);
    journal.append(&snapshot).unwrap();
    drop(journal);
    let db = Connection::open(path.with_extension("sqlite")).unwrap();
    let session_key = source.session.to_be_bytes();
    let message_key = source.message.to_be_bytes();
    let parameters = params![source.project.id, session_key, message_key];
    db.execute(
        "DELETE FROM chunks WHERE project=?1 AND session=?2 AND message=?3",
        parameters,
    )
    .unwrap();
    assert_eq!(db.execute(
        "DELETE FROM messages WHERE project=?1 AND session=?2 AND message=?3",
        parameters,
    ).unwrap(), 1);
    let waterline = db
        .query_row("SELECT max(seq) FROM commits", [], |row| row.get(0))
        .unwrap();
    (source, waterline)
}
