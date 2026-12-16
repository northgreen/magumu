mod source_registration;

use super::*;
use composition_compat::{ComponentValue, Effect, Object};
use proptest::prelude::*;
use proptest::strategy::ValueTree;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};
use tokio::sync::broadcast::error::TryRecvError;

fn run_local(future: impl std::future::Future<Output = ()>) {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(tokio::task::LocalSet::new().run_until(future));
}

async fn close_fixture(engine: &Engine) {
    engine.client.snapshot().await.unwrap();
    let application = engine.client.application();
    application.shutdown().await.unwrap();
    assert_eq!(application.executor().live_endpoints(), 0);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(4))]

    #[test]
    fn checkpoint_coalesces_publications_and_preserves_pending_transactions(
        changes in prop::collection::vec("[a-z]{1,16}", 2..6),
        tail in "[a-z]{1,16}",
    ) {
        run_local(coalesced_transactions(changes, tail));
    }

    #[test]
    fn checkpoint_candidate_rollback_truncates_only_speculative_publications(
        prefix in 1usize..5,
        speculative in prop::collection::vec("[a-z]{1,16}", 2..6),
    ) {
        run_local(async {
            for prefix in [0, prefix] {
                rolled_back_candidate(prefix, speculative.clone()).await;
            }
        });
    }
}

async fn coalesced_transactions(changes: Vec<String>, tail: String) {
    // 准备：独立单写者以真实写入队列观测每次persist的提交。
    let root = tempfile::tempdir().unwrap();
    let (mut engine, _, _registrations) =
        crate::approval::regressions::fixture(root.path());
    let (writer, mut writes) = mpsc::unbounded_channel();
    engine.writer = Some(writer);
    let mut events = engine.events.subscribe();
    let confirmed = Rc::new(RefCell::new(Vec::new()));

    // 触发：一次事务多次发布，最后的流事件也进入完整快照及确认序号。
    for (index, change) in changes.iter().enumerate() {
        engine.snapshot.notices.push(change.clone());
        engine.publish(EventKind::Changed);
        let confirmed = confirmed.clone();
        let mut before_confirmation = engine.events.subscribe();
        engine.confirmations.push(Box::new(move |error| {
            assert_eq!(error, None);
            assert!(matches!(
                before_confirmation.try_recv(),
                Err(TryRecvError::Empty)
            ));
            confirmed.borrow_mut().push(index);
        }));
    }
    engine.worker(crate::runner::WorkerEvent::Delta {
        run: 3,
        text: tail.clone(),
    });
    assert!(writes.try_recv().is_err());
    let first = engine.snapshot.sequence;
    engine.persist();
    let write = writes.try_recv().unwrap();
    assert_eq!(write.sequence, first);
    let snapshot = write.snapshot.unwrap();
    assert_eq!(snapshot.sequence, first);
    assert_eq!(snapshot.notices, changes);
    assert_eq!(snapshot.runs[&3].text, tail);
    assert!(writes.try_recv().is_err());
    assert!(engine.checkpoints.is_empty());
    assert!(confirmed.borrow().is_empty());
    assert!(matches!(events.try_recv(), Err(TryRecvError::Empty)));

    // 第二次persist保留独立回执；无新发布的确认继续等待最新提交。
    engine.publish(EventKind::Changed);
    let second = engine.snapshot.sequence;
    let (reply, mut second_result) = oneshot::channel();
    engine.confirm(reply, Ok(second));
    engine.persist();
    let write = writes.try_recv().unwrap();
    assert_eq!(write.sequence, second);
    assert_eq!(write.snapshot.unwrap().sequence, second);
    let (reply, mut barrier) = oneshot::channel();
    engine.confirm(reply, Ok(()));
    engine.persist();
    assert!(writes.try_recv().is_err());
    assert_eq!(
        engine.commits.keys().copied().collect::<Vec<_>>(),
        vec![first, second]
    );

    // 断言：每次真实回执先确认本批命令，再按原序发布事件。
    engine.checkpoint(first, Ok(()));
    assert_eq!(*confirmed.borrow(), (0..changes.len()).collect::<Vec<_>>());
    for sequence in 1..=first {
        let event = events.try_recv().unwrap();
        assert_eq!(event.sequence, sequence);
        if sequence < first {
            assert!(matches!(event.kind, EventKind::Changed));
        } else {
            assert!(matches!(event.kind,
                EventKind::TextDelta { run: 3, text } if text == tail));
        }
    }
    assert!(matches!(events.try_recv(), Err(TryRecvError::Empty)));
    assert!(matches!(
        second_result.try_recv(),
        Err(oneshot::error::TryRecvError::Empty)
    ));
    assert!(matches!(
        barrier.try_recv(),
        Err(oneshot::error::TryRecvError::Empty)
    ));
    engine.checkpoint(second, Ok(()));
    assert_eq!(second_result.try_recv().unwrap(), Ok(second));
    assert_eq!(barrier.try_recv().unwrap(), Ok(()));
    assert_eq!(events.try_recv().unwrap().sequence, second);
    assert!(engine.commits.is_empty());

    // 单独的流事件仍沿既有事件路径交付，完整写入只由持久发布触发。
    engine.worker(crate::runner::WorkerEvent::Delta { run: 3, text: tail });
    engine.persist();
    assert!(writes.try_recv().is_err());
    assert_eq!(events.try_recv().unwrap().sequence, second + 1);
    close_fixture(&engine).await;
}

async fn rolled_back_candidate(prefix: usize, speculative: Vec<String>) {
    let root = tempfile::tempdir().unwrap();
    let (mut engine, _, _registrations) =
        crate::approval::regressions::fixture(root.path());
    let (writer, mut writes) = mpsc::unbounded_channel();
    engine.writer = Some(writer);
    let mut events = engine.events.subscribe();
    for _ in 0..prefix {
        engine.publish(EventKind::Changed);
    }
    let previous = engine.snapshot.clone();
    let checkpoints = engine.checkpoints.len();
    let outgoing = engine.outgoing.len();

    // 准备候选中间状态，随后由真实任务状态检查拒绝候选。
    for text in speculative {
        engine
            .snapshot
            .runs
            .get_mut(&3)
            .unwrap()
            .text
            .push_str(&text);
        engine.publish(EventKind::Changed);
    }
    let result = engine.task_command(Command::StartAssignedTask {
        task: 2,
        revision: 0,
    });
    assert!(matches!(&result, Err(Error::InvalidTransition(_))));
    let expected = result.clone();
    engine.snapshot = previous;
    engine.checkpoints.truncate(checkpoints);
    engine.outgoing.truncate(outgoing);
    let (reply, mut rejected) = oneshot::channel();
    engine.confirm(reply, result);
    engine.persist();

    // 截断保留原有待确认发布；空前缀完全移除候选检查点。
    if prefix > 0 {
        let write = writes.try_recv().unwrap();
        assert_eq!(write.sequence, prefix as u64);
        assert!(write.snapshot.unwrap().runs[&3].text.is_empty());
        assert!(matches!(
            rejected.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));
        engine.checkpoint(write.sequence, Ok(()));
    }
    assert_eq!(rejected.try_recv().unwrap(), expected);
    assert!(writes.try_recv().is_err());
    for sequence in 1..=prefix as u64 {
        assert_eq!(events.try_recv().unwrap().sequence, sequence);
    }
    assert!(matches!(events.try_recv(), Err(TryRecvError::Empty)));
    assert!(engine.checkpoints.is_empty());
    assert!(engine.commits.is_empty());
    close_fixture(&engine).await;
}

#[tokio::test]
async fn checkpoint_failure_keeps_confirmation_event_and_deferred_order() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (mut engine, _, _registrations) =
                crate::approval::regressions::fixture(root.path());
            let (writer, mut writes) = mpsc::unbounded_channel();
            engine.writer = Some(writer);
            let mut events = engine.events.subscribe();
            let confirmed = Rc::new(RefCell::new(Vec::new()));
            let failure = Error::Io(root.path().display().to_string());
            for batch in 0..2 {
                engine.publish(EventKind::Changed);
                let mut event_order = engine.events.subscribe();
                let confirmed = confirmed.clone();
                let failure = failure.clone();
                engine.confirmations.push(Box::new(move |error| {
                    assert_eq!(error, Some(failure));
                    for sequence in 1..=batch {
                        assert_eq!(
                            event_order.try_recv().unwrap().sequence,
                            sequence
                        );
                    }
                    assert!(matches!(
                        event_order.try_recv(),
                        Err(TryRecvError::Empty)
                    ));
                    confirmed.borrow_mut().push(batch);
                }));
                engine.persist();
                let write = writes.try_recv().unwrap();
                assert_eq!(write.sequence, batch + 1);
                assert_eq!(write.snapshot.unwrap().sequence, batch + 1);
            }
            let (reply, mut deferred) = oneshot::channel();
            engine.worker(crate::runner::WorkerEvent::ExternalPrepare {
                run: 3,
                reply,
            });
            assert_eq!(engine.deferred_workers.len(), 1);

            engine.checkpoint(1, Err(failure.clone()));
            assert_eq!(engine.storage_error, Some(failure.clone()));
            assert!(engine.stopping);
            assert!(engine.controls[&3].cancel.is_cancelled());
            assert_eq!(*confirmed.borrow(), vec![0]);
            assert_eq!(events.try_recv().unwrap().sequence, 1);
            assert_eq!(engine.deferred_workers.len(), 1);
            assert!(matches!(
                deferred.try_recv(),
                Err(oneshot::error::TryRecvError::Empty)
            ));

            engine.checkpoint(2, Err(Error::Interrupted));
            assert_eq!(*confirmed.borrow(), vec![0, 1]);
            assert_eq!(events.try_recv().unwrap().sequence, 2);
            assert!(engine.commits.is_empty());
            assert!(engine.deferred_workers.is_empty());
            engine.persist();
            assert!(matches!(deferred.try_recv(),
                Ok(Err(error)) if error == failure));
            assert!(writes.try_recv().is_err());
            close_fixture(&engine).await;
        })
        .await;
}

#[tokio::test]
async fn checkpoint_writer_failure_preserves_error_and_drains_in_sequence() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let application = Application::new();
            application.start().await.unwrap();
            let calls = Rc::new(Cell::new(0));
            let counter = calls.clone();
            let mut runner = proptest::test_runner::TestRunner::default();
            let seed = any::<u64>().new_tree(&mut runner).unwrap().current();
            let original = Error::Io(format!("incident-{seed}"));
            let failure = original.clone();
            application
                .provide(
                    crate::components::journal::contract(),
                    move |owner, executor| {
                        let counter = counter.clone();
                        let failure = failure.clone();
                        Box::pin(async move {
                            Object::export(
                                &executor,
                                owner,
                                crate::components::journal::contract(),
                                move |_, _, mut args| {
                                    let counter = counter.clone();
                                    let failure = failure.clone();
                                    Box::pin(async move {
                                        Snapshot::from_value(args.remove(0))?;
                                        counter.set(counter.get() + 1);
                                        Ok(Effect::read(
                                            Err::<(), Error>(failure)
                                                .into_value()?,
                                        ))
                                    })
                                },
                            )
                        })
                    },
                )
                .await
                .unwrap();
            let journal = crate::components::journal::install(
                &application,
                Journal::memory(),
            )
            .await
            .unwrap();
            let (reply, mut received) = mpsc::channel(1);
            let (writer, task) = start(journal, reply);
            let first = seed >> 1;
            for sequence in first..first + 4 {
                writer
                    .send(Write {
                        sequence,
                        snapshot: Ok(Snapshot {
                            sequence,
                            ..Snapshot::default()
                        }),
                        timing: Timing::new(sequence, "writer"),
                        message_bases: None,
                    })
                    .ok()
                    .unwrap();
            }
            drop(writer);
            for sequence in first..first + 4 {
                let input = tokio::time::timeout(
                    std::time::Duration::from_secs(3),
                    received.recv(),
                )
                .await
                .unwrap()
                .unwrap();
                let Input::Checkpoint {
                    sequence: actual,
                    result,
                } = input
                else {
                    panic!("checkpoint expected")
                };
                assert_eq!(actual, sequence);
                let error = result.unwrap_err();
                assert_eq!(error.kind(), original.kind());
                assert_eq!(error.to_string(), original.to_string());
            }
            task.await.unwrap();
            assert_eq!(calls.get(), 1);
            assert!(received.recv().await.is_none());
            application.shutdown().await.unwrap();
            assert_eq!(application.executor().live_endpoints(), 0);
        })
        .await;
}
