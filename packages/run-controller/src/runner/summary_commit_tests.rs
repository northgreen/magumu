use super::*;
use crate::coordinator::Input;
use std::{path::Path, rc::Rc, time::Duration};
use tokio::sync::{mpsc, oneshot::error::TryRecvError};

fn prepared_summary(engine: &mut Engine) -> (SummaryBinding, Summary) {
    engine.models.insert("test".into(), Rc::new(DemoModel));
    engine.available_models = vec!["test".into()];
    engine.snapshot.sessions.insert(
        4,
        Session {
            id: 4,
            messages: vec![
                Message::text("user", "first request"),
                Message::text("assistant", "first response"),
                Message::text("user", "current request"),
            ],
            summaries: vec![],
            recovery: RecoveryState::default(),
            context_tokens: 0,
            context_revision: 1,
        },
    );
    let catalog = engine.tools.snapshot();
    let prepared = engine.prepare(3, catalog, None, None).unwrap();
    let binding = prepared.summary_binding(engine.snapshot.runs[&3].lease);
    let summary = Summary {
        start: 0,
        end: 2,
        source_digest: digest(&prepared.full_session().unwrap().messages[..2]),
        text: "First exchange completed.".into(),
        generator: "test".into(),
        active: true,
    };
    (binding.unwrap(), summary)
}

fn submit(
    engine: &mut Engine,
    binding: SummaryBinding,
    summary: Summary,
) -> oneshot::Receiver<Result<()>> {
    let (reply, confirmed) = oneshot::channel();
    engine.worker(WorkerEvent::Summary {
        run: 3,
        binding,
        summary: Box::new(summary),
        reply,
    });
    confirmed
}

#[tokio::test]
async fn automatic_summary_waits_for_its_checkpoint_and_propagates_failure() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for result in [Ok(()), Err(Error::Io("summary checkpoint".into()))]
            {
                let root = tempfile::tempdir().unwrap();
                let (mut engine, _, _registrations) =
                    crate::approval::regressions::fixture(root.path());
                let (binding, summary) = prepared_summary(&mut engine);
                let (writer, mut writes) = mpsc::unbounded_channel();
                engine.writer = Some(writer);
                engine.publish(EventKind::Changed);
                let source = engine.snapshot.sequence;
                engine.persist();
                assert!(writes.try_recv().is_ok());

                let mut confirmed = submit(&mut engine, binding, summary);
                assert_eq!(confirmed.try_recv(), Err(TryRecvError::Empty));
                assert!(engine.snapshot.sessions[&4].summaries.is_empty());
                engine.checkpoint(source, Ok(()));
                assert_eq!(engine.snapshot.sessions[&4].summaries.len(), 1);
                assert_eq!(confirmed.try_recv(), Err(TryRecvError::Empty));

                let publication = engine.snapshot.sequence;
                assert!(publication > source);
                engine.persist();
                assert!(writes.try_recv().is_ok());
                assert_eq!(confirmed.try_recv(), Err(TryRecvError::Empty));
                engine.checkpoint(publication, result.clone());
                assert_eq!(confirmed.try_recv().unwrap(), result);
                engine.client.application().shutdown().await.unwrap();
            }
        })
        .await;
}

#[tokio::test]
async fn automatic_summary_rejects_every_stale_binding() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (mut engine, _, _registrations) =
                crate::approval::regressions::fixture(root.path());
            let (binding, summary) = prepared_summary(&mut engine);
            let generation = binding.historian_generation;
            let revision = binding.revision;
            type StaleCase = (fn(&mut SummaryBinding), Error);
            let cases: [StaleCase; 5] = [
                (|b| b.lease += 1, Error::Cancelled),
                (|b| b.revision += 1, stale(revision)),
                (|b| b.historian_generation += 1, stale(generation)),
                (|b| b.binding_revision += 1, stale(binding.binding_revision)),
                (|b| b.policy_revision += 1, stale(binding.policy_revision)),
            ];
            let (writer, mut writes) = mpsc::unbounded_channel();
            engine.writer = Some(writer);
            for (mutate, error) in cases {
                let mut candidate = SummaryBinding {
                    model: binding.model.clone(),
                    ..binding
                };
                mutate(&mut candidate);
                let mut confirmed =
                    submit(&mut engine, candidate, summary.clone());
                let session = &engine.snapshot.sessions[&4];
                assert_eq!(session.context_revision, revision);
                assert_eq!(session.recovery.historian_generation, generation);
                assert!(session.summaries.is_empty());
                assert!(
                    engine
                        .snapshot
                        .notices
                        .last()
                        .unwrap()
                        .starts_with("Historian发布失败")
                );
                engine.persist();
                assert!(writes.try_recv().is_ok());
                engine.checkpoint(engine.snapshot.sequence, Ok(()));
                assert_eq!(confirmed.try_recv().unwrap(), Err(error));
            }
            engine.client.application().shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn automatic_summary_observes_real_sqlite_commit_outcome() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for reject_commit in [false, true] {
                sqlite_summary_commit(reject_commit).await;
            }
        })
        .await;
}

async fn sqlite_summary_commit(reject_commit: bool) {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("session.jsonl");
    let (mut engine, _, _registrations) =
        crate::approval::regressions::fixture(root.path());
    let (binding, summary) = prepared_summary(&mut engine);
    let expected = serde_json::to_value([&summary]).unwrap();
    let application = Application::new();
    application.start().await.unwrap();
    let (journal, _) = Journal::open(&path).unwrap();
    let journal = crate::components::journal::install(&application, journal)
        .await
        .unwrap();
    let (reply, mut receipts) = mpsc::channel(1);
    let (writer, task) = crate::checkpoint::start(journal, reply);
    engine.writer = Some(writer);

    engine.publish(EventKind::Changed);
    engine.persist();
    receive_sqlite_checkpoint(&mut engine, &mut receipts)
        .await
        .unwrap();
    let baseline = Journal::read_latest(&path).unwrap();
    assert_eq!(baseline.sequence, engine.snapshot.sequence);
    assert!(baseline.sessions[&4].summaries.is_empty());
    if reject_commit {
        reject_sqlite_summary_commit(&path);
    }

    let mut confirmed = submit(&mut engine, binding, summary);
    assert_eq!(engine.snapshot.sessions[&4].summaries.len(), 1);
    engine.persist();
    assert_eq!(confirmed.try_recv(), Err(TryRecvError::Empty));
    let result = receive_sqlite_checkpoint(&mut engine, &mut receipts).await;
    assert_eq!(confirmed.try_recv().unwrap(), result);
    let durable = Journal::read_latest(&path).unwrap();
    if reject_commit {
        assert!(matches!(result, Err(Error::Io(message))
            if message.contains("reject summary checkpoint")));
        assert_eq!(durable.sequence, baseline.sequence);
        assert!(durable.sessions[&4].summaries.is_empty());
    } else {
        result.unwrap();
        assert_eq!(durable.sequence, engine.snapshot.sequence);
        assert!(durable.sequence > baseline.sequence);
        assert_eq!(
            serde_json::to_value(&durable.sessions[&4].summaries).unwrap(),
            expected
        );
    }

    drop(engine.writer.take());
    task.await.unwrap();
    application.shutdown().await.unwrap();
    engine.client.application().shutdown().await.unwrap();
}

fn reject_sqlite_summary_commit(path: &Path) {
    rusqlite::Connection::open(path.with_extension("sqlite"))
        .unwrap()
        .execute_batch(
            "CREATE TRIGGER reject_summary_root BEFORE UPDATE ON entity_head
             BEGIN SELECT RAISE(ABORT, 'reject summary checkpoint'); END;",
        )
        .unwrap();
}

async fn receive_sqlite_checkpoint(
    engine: &mut Engine,
    receipts: &mut mpsc::Receiver<Input>,
) -> Result<()> {
    let receipt = tokio::time::timeout(Duration::from_secs(3), receipts.recv())
        .await
        .expect("SQLite checkpoint timed out")
        .expect("checkpoint writer stopped without a receipt");
    let Input::Checkpoint { sequence, result } = receipt else {
        panic!("expected a SQLite checkpoint receipt");
    };
    assert_eq!(sequence, engine.snapshot.sequence);
    engine.checkpoint(sequence, result.clone());
    result
}

fn stale(actual: u64) -> Error {
    Error::Conflict {
        expected: actual + 1,
        actual,
    }
}
