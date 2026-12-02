use super::*;
use composition_compat::{ComponentValue, Effect, Object};
use proptest::prelude::*;
use proptest::strategy::ValueTree;
use std::{cell::Cell, rc::Rc};

#[test]
fn checkpoint_source_preserves_failure_confirmation_event_deferred_order() {
    // 固定既有Actor处理顺序；运行期响应与排空由component_journal覆盖。
    let source = include_str!("../checkpoint.rs");
    let handler = source.split("pub(crate) fn checkpoint(").nth(1).unwrap();
    let handler = handler
        .split("pub(crate) fn cancel_confirmations")
        .next()
        .unwrap();
    let boundaries = [
        "timing.finish(\"confirmation_received\"",
        "self.storage_failed(error)",
        "self.commits.remove(&sequence)",
        "confirmation(self.storage_error.clone())",
        "self.events.send(event)",
        "self.commits.is_empty()",
        "self.worker(event)",
    ];
    let positions: Vec<_> = boundaries
        .iter()
        .map(|boundary| handler.find(boundary).unwrap())
        .collect();
    assert!(positions.windows(2).all(|pair| pair[0] < pair[1]));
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
                        snapshot: Snapshot {
                            sequence,
                            ..Snapshot::default()
                        },
                        timing: Timing::new(sequence, "writer"),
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
