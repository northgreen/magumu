//! 来源登记失败沿写入队列确认，保留此前提交的持久结果。
use super::*;
use std::time::Duration;

#[tokio::test]
async fn source_registration_failure_preserves_earlier_durable_receipt() {
    tokio::task::LocalSet::new().run_until(exercise()).await;
}

async fn exercise() {
    let root = tempfile::tempdir().unwrap();
    let (mut engine, _, _registrations) =
        crate::approval::regressions::fixture(root.path());
    let path = root.path().join("session.jsonl");
    let (journal, _) = Journal::open(&path).unwrap();
    let storage = Application::new();
    storage.start().await.unwrap();
    let journal = crate::components::journal::install(&storage, journal)
        .await
        .unwrap();
    let (reply, mut receipts) = mpsc::channel(1);
    let (writer, task) = start(journal, reply);
    engine.writer = Some(writer);
    let mut events = engine.events.subscribe();

    engine.snapshot.sessions.insert(4, session(4));
    let first = submit(&mut engine);
    let first_source = engine.snapshot.sessions[&4].recovery.sources[0].clone();

    let valid = engine.snapshot.sessions.get_mut(&4).unwrap();
    valid
        .messages
        .push(Message::text("assistant", "未提交的追加"));
    let mut invalid = session(5);
    let mut orphan = Message::text("tool", "无对应调用的回执");
    orphan.call_id = Some("missing".into());
    invalid.messages.push(orphan);
    engine.snapshot.sessions.insert(5, invalid);
    let second = submit(&mut engine);
    assert_eq!(
        engine.snapshot.sessions[&4].recovery.sources,
        [first_source]
    );
    assert_eq!(engine.snapshot.sessions[&4].recovery.next_message, 1);
    assert!(engine.snapshot.sessions[&5].recovery.sources.is_empty());
    assert!(!engine.stopping);

    let (sequence, result) = receipt(&mut receipts).await;
    assert_eq!(sequence, 1);
    assert_eq!(result, Ok(()));
    engine.checkpoint(sequence, result);
    assert_eq!(first.await.unwrap(), Ok(()));
    assert_eq!(events.try_recv().unwrap().sequence, 1);

    let (sequence, result) = receipt(&mut receipts).await;
    let expected = Error::Recovery(RecoveryError::MissingSource);
    assert_eq!(sequence, 2);
    assert_eq!(result, Err(expected.clone()));
    engine.checkpoint(sequence, result);
    assert_eq!(second.await.unwrap(), Err(expected));
    assert_eq!(events.try_recv().unwrap().sequence, 2);
    assert!(engine.stopping);
    assert!(engine.commits.is_empty());

    let durable = Journal::read_latest(&path).unwrap();
    assert_eq!(durable.sequence, 1);
    assert_eq!(durable.sessions[&4].messages.len(), 1);
    assert_eq!(durable.sessions[&4].recovery.sources.len(), 1);
    assert!(!durable.sessions.contains_key(&5));
    engine.writer.take();
    task.await.unwrap();
    storage.shutdown().await.unwrap();
    assert_eq!(storage.executor().live_endpoints(), 0);
    close_fixture(&engine).await;
}

fn session(id: Id) -> Session {
    Session {
        id,
        messages: vec![Message::text("user", "已接受的原文")],
        summaries: vec![],
        context_tokens: 0,
        context_revision: 1,
        recovery: RecoveryState {
            project: ProjectIdentity {
                id: format!("isolated-session-{id}"),
            },
            ..Default::default()
        },
    }
}

fn submit(engine: &mut Engine) -> oneshot::Receiver<Result<()>> {
    engine.publish(EventKind::Changed);
    let (reply, result) = oneshot::channel();
    engine.confirm(reply, Ok(()));
    engine.persist();
    result
}

async fn receipt(input: &mut mpsc::Receiver<Input>) -> (u64, Result<()>) {
    let Some(Input::Checkpoint { sequence, result }) =
        tokio::time::timeout(Duration::from_secs(10), input.recv())
            .await
            .unwrap()
    else {
        panic!("Journal 写入队列未返回确认");
    };
    (sequence, result)
}

#[tokio::test]
async fn queued_checkpoint_copies_only_each_new_message_tail() {
    tokio::task::LocalSet::new()
        .run_until(inspect_queued_tails())
        .await;
}

async fn inspect_queued_tails() {
    let root = tempfile::tempdir().unwrap();
    let (mut engine, _, _registrations) =
        crate::approval::regressions::fixture(root.path());
    let (writer, mut writes) = mpsc::unbounded_channel();
    engine.writer = Some(writer);
    engine.durable_history = true;
    let mut original = session(4);
    original.messages[0].content = "原".repeat(256 * 1024);
    engine.snapshot.sessions.insert(4, original);
    drop(submit(&mut engine));
    let first = writes.try_recv().unwrap();
    assert!(first.message_bases.is_none());
    assert_eq!(first.snapshot.unwrap().sessions[&4].messages.len(), 1);

    for ordinal in 1..=2 {
        let message = Message::text("user", format!("新消息 {ordinal}"));
        engine
            .snapshot
            .sessions
            .get_mut(&4)
            .unwrap()
            .messages
            .push(message.clone());
        drop(submit(&mut engine));
        let write = writes.try_recv().unwrap();
        assert_eq!(write.message_bases.unwrap()[&4], ordinal);
        let tail = write.snapshot.unwrap();
        assert_eq!(tail.sessions[&4].messages, [message]);
        assert_eq!(tail.sessions[&4].recovery.sources.len(), ordinal + 1);
    }
    assert_eq!(engine.snapshot.sessions[&4].messages.len(), 3);
    assert_eq!(engine.commits.len(), 3);
    engine.writer.take();
    close_fixture(&engine).await;
}

/// The production writer must resolve each tail against the preceding commit.
#[tokio::test]
async fn queued_tails_reopen_in_original_order() {
    tokio::task::LocalSet::new()
        .run_until(exercise_durable_tails(false))
        .await;
}

#[tokio::test]
async fn legacy_message_prefix_is_archived_before_tail_writes_resume() {
    tokio::task::LocalSet::new()
        .run_until(exercise_durable_tails(true))
        .await;
}

async fn exercise_durable_tails(legacy: bool) {
    let root = tempfile::tempdir().unwrap();
    let (mut engine, _, _registrations) =
        crate::approval::regressions::fixture(root.path());
    let path = root.path().join("tails.jsonl");
    let (journal, _) = Journal::open(&path).unwrap();
    let storage = Application::new();
    storage.start().await.unwrap();
    let journal = crate::components::journal::install(&storage, journal)
        .await
        .unwrap();
    let (reply, mut receipts) = mpsc::channel(1);
    let (writer, task) = start(journal, reply);
    engine.writer = Some(writer);
    engine.durable_history = true;
    let mut original = session(4);
    let project = original.recovery.project.clone();
    if legacy {
        original.recovery.project = ProjectIdentity { id: String::new() };
    }
    engine.snapshot.sessions.insert(4, original);
    let mut pending = vec![submit(&mut engine)];
    if legacy {
        assert_eq!(engine.queued_message_bases.as_ref().unwrap()[&4], 1);
        assert_eq!(engine.queued_source_heads[&4], 0);
        engine
            .snapshot
            .sessions
            .get_mut(&4)
            .unwrap()
            .recovery
            .project = project;
    }
    for ordinal in 1..=2 {
        engine
            .snapshot
            .sessions
            .get_mut(&4)
            .unwrap()
            .messages
            .push(Message::text("user", format!("后续消息 {ordinal}")));
        pending.push(submit(&mut engine));
    }
    assert_eq!(engine.commits.len(), 3);
    for (index, pending) in pending.into_iter().enumerate() {
        let (sequence, result) = receipt(&mut receipts).await;
        assert_eq!(sequence, index as u64 + 1);
        assert_eq!(result, Ok(()));
        engine.checkpoint(sequence, result);
        assert_eq!(pending.await.unwrap(), Ok(()));
    }
    let restored = Journal::read_latest(&path).unwrap();
    let expected = &engine.snapshot.sessions[&4];
    let actual = &restored.sessions[&4];
    assert_eq!(actual.messages, expected.messages);
    assert_eq!(actual.recovery.sources, expected.recovery.sources);
    assert_eq!(restored.sequence, engine.snapshot.sequence);
    assert_eq!(actual.recovery.sources.len(), 3);
    assert_eq!(engine.queued_source_heads[&4], 3);

    // Removing a session must not send an orphaned prefix base to storage.
    engine.snapshot.sessions.remove(&4).unwrap();
    let pending = submit(&mut engine);
    let (sequence, result) = receipt(&mut receipts).await;
    assert_eq!(sequence, restored.sequence + 1);
    assert_eq!(result, Ok(()));
    engine.checkpoint(sequence, result);
    assert_eq!(pending.await.unwrap(), Ok(()));

    engine.writer.take();
    task.await.unwrap();
    storage.shutdown().await.unwrap();
    let (_, restored) = Journal::open(&path).unwrap();
    assert!(!restored.sessions.contains_key(&4));
    assert_eq!(restored.sequence, sequence);
    close_fixture(&engine).await;
}
