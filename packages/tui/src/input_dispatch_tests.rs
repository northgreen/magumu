//! 输入顺序、取消观察和容量限制的确定性测试。
use super::*;
use proptest::prelude::*;
use std::{cell::RefCell, rc::Rc};

fn completion() -> Completion {
    Completion {
        result: Ok(InputReply {
            command: None,
            auto_assign: None,
            quitting: false,
        }),
        viewport: false,
    }
}

#[tokio::test]
async fn snapshot_commit_gate_keeps_input_and_prepare_live() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = composition_host::Application::new();
            app.start().await.unwrap();
            let ui = DesktopSession::mount_bootstrap(
                &app,
                crate::Bindings::default(),
            )
            .await
            .unwrap();
            let (send, receive) = tokio::sync::oneshot::channel::<()>();
            let next = magumu_session_api::Snapshot {
                sequence: 17,
                ..Default::default()
            };
            let mut applying =
                Box::pin(ui.apply_snapshot_when_ready(next, receive));
            // 提交观察进入等待后，仍可准备旧快照并接收新的编辑。
            while !ui.state().borrow().prepared_snapshots.is_pending() {
                tokio::select! {
                    biased;
                    _ = &mut applying => panic!("snapshot crossed its gate"),
                    _ = tokio::task::yield_now() => {},
                }
            }
            ui.dispatch(InputAction::Paste("快照等待期间的草稿".into()))
                .await
                .unwrap();
            ui.dispatch(InputAction::Prepare {
                width: 100,
                height: 30,
            })
            .await
            .unwrap();
            assert_eq!(ui.sequence(), 0);
            send.send(()).unwrap();
            applying.await.unwrap();
            assert_eq!(ui.sequence(), 17);
            assert!(
                ui.inspect()
                    .await
                    .unwrap()
                    .buffers
                    .iter()
                    .any(|buffer| buffer.text == "快照等待期间的草稿")
            );
            ui.close().await.unwrap();
            app.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn attached_agents_keep_editor_and_status_in_sync_when_switching() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = composition_host::Application::new();
            app.start().await.unwrap();
            let ui = DesktopSession::mount_bootstrap(
                &app,
                crate::Bindings::default(),
            )
            .await
            .unwrap();
            let mut snapshot = magumu_session_api::Snapshot::default();
            for id in [2, 76] {
                snapshot.agents.insert(
                    id,
                    magumu_session_api::Agent {
                        id,
                        name: format!("switch-{id}"),
                        role: String::new(),
                        model: String::new(),
                        workspace: std::env::temp_dir(),
                        session: id,
                        current: None,
                        queue: vec![],
                        revision: 0,
                        enabled: true,
                        backend: None,
                    },
                );
            }
            ui.apply_prepared_snapshot(snapshot).await.unwrap();
            ui.dispatch(InputAction::Prepare {
                width: 120,
                height: 35,
            })
            .await
            .unwrap();
            ui.dispatch(InputAction::Key(crossterm::event::KeyEvent::new(
                crossterm::event::KeyCode::Down,
                crossterm::event::KeyModifiers::ALT,
            )))
            .await
            .unwrap();
            assert_eq!(ui.state().borrow().focused_agent(), Some(76));
            ui.dispatch(InputAction::Prepare {
                width: 120,
                height: 35,
            })
            .await
            .unwrap();
            {
                let state = ui.state();
                let state = state.borrow();
                let status =
                    state.shared_buffers[&(crate::BufferKind::Status as u8)];
                assert!(
                    state
                        .desktop
                        .buffer(status)
                        .unwrap()
                        .content
                        .text()
                        .contains("switch-76")
                );
            }
            ui.close().await.unwrap();
            app.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn bootstrap_exit_stays_live_with_pending_input_and_draw() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = composition_host::Application::new();
            app.start().await.unwrap();
            let ui = DesktopSession::mount_bootstrap(
                &app,
                crate::Bindings::default(),
            )
            .await
            .unwrap();
            let entered = Rc::new(tokio::sync::Notify::new());
            let drawing = Rc::new(tokio::sync::Notify::new());
            let mut calls = InputDispatch::default();
            let started = entered.clone();
            calls
                .push(
                    0,
                    async move {
                        started.notify_one();
                        std::future::pending().await
                    }
                    .boxed_local(),
                )
                .unwrap();
            let (send, mut receive) = tokio::sync::mpsc::unbounded_channel();
            let mut events =
                futures_util::stream::poll_fn(move |cx| receive.poll_recv(cx));
            let bootstrap = async {
                entered.notified().await;
                drawing.notified().await;
                send.send(Ok(crossterm::event::Event::Key(
                    crossterm::event::KeyEvent::new(
                        crossterm::event::KeyCode::Char('d'),
                        crossterm::event::KeyModifiers::CONTROL,
                    ),
                )))
                .unwrap();
                Ok(())
            };
            let mut replies = Vec::new();
            let result = tokio::time::timeout(
                std::time::Duration::from_secs(2),
                crate::bootstrap::bootstrap_events(
                    &ui,
                    &mut events,
                    &mut calls,
                    &mut replies,
                    bootstrap,
                    || async {
                        drawing.notify_one();
                        std::future::pending::<Result<()>>().await
                    },
                ),
            )
            .await
            .unwrap()
            .unwrap();
            assert_eq!(result, None);
            assert_eq!(calls.len(), 1);
            calls.clear();
            ui.close().await.unwrap();
            app.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn bootstrap_paste_and_accepted_command_survive_handoff_once() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = composition_host::Application::new();
            app.start().await.unwrap();
            let ui = DesktopSession::mount_bootstrap(
                &app,
                crate::Bindings::default(),
            )
            .await
            .unwrap();
            let observed = Rc::new(std::cell::Cell::new(0));
            let mut calls = InputDispatch::default();
            let count = observed.clone();
            calls
                .push(
                    0,
                    async move {
                        count.set(count.get() + 1);
                        let mut result = completion();
                        result.result.as_mut().unwrap().command = Some(
                            magumu_session_api::Command::SetAgentEnabled {
                                agent: 19,
                                enabled: true,
                            },
                        );
                        result
                    }
                    .boxed_local(),
                )
                .unwrap();
            let paste = format!("启动粘贴-{}", std::process::id());
            let (send, mut receive) = tokio::sync::mpsc::unbounded_channel();
            send.send(Ok(crossterm::event::Event::Paste(paste.clone())))
                .unwrap();
            let mut events =
                futures_util::stream::poll_fn(move |cx| receive.poll_recv(cx));
            let visible = tokio::sync::Notify::new();
            let mut replies = Vec::new();
            let result = tokio::time::timeout(
                std::time::Duration::from_secs(5),
                crate::bootstrap::bootstrap_events(
                    &ui,
                    &mut events,
                    &mut calls,
                    &mut replies,
                    async {
                        visible.notified().await;
                        Ok(())
                    },
                    || async {
                        let snapshot = ui.inspect().await?;
                        if snapshot.buffers.iter().any(|b| b.text == paste) {
                            visible.notify_one();
                        }
                        Ok(())
                    },
                ),
            )
            .await
            .unwrap()
            .unwrap();
            assert_eq!(result, Some(()));
            assert_eq!(observed.get(), 1);
            assert!(calls.is_empty());
            assert_eq!(replies.len(), 1);
            assert!(matches!(
                replies.pop().unwrap().command,
                Some(magumu_session_api::Command::SetAgentEnabled {
                    agent: 19,
                    enabled: true,
                }),
            ));
            assert!(replies.is_empty());
            ui.close().await.unwrap();
            app.shutdown().await.unwrap();
        })
        .await;
}

proptest! {
    #[test]
    fn accepted_calls_keep_order_and_both_budgets(
        inputs in prop::collection::vec((0usize..MAX_BYTES * 2, any::<bool>()),
            1..600),
    ) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build().unwrap();
        runtime.block_on(async {
            let mut queue = InputDispatch::default();
            let observed = Rc::new(RefCell::new(Vec::new()));
            let mut accepted = Vec::new();
            for (id, (bytes, drain)) in inputs.into_iter().enumerate() {
                let observed = observed.clone();
                let admitted = queue.push(bytes, async move {
                    observed.borrow_mut().push(id);
                    completion()
                }.boxed_local());
                if admitted.is_ok() {
                    accepted.push(id);
                } else {
                    assert!(matches!(admitted,
                        Err(Error::InvalidTransition(_))));
                }
                assert!(queue.calls.len() <= MAX_EVENTS);
                assert!(queue.bytes <= MAX_BYTES);
                if drain && !queue.is_empty() {
                    queue.next().await.result.unwrap();
                }
            }
            while !queue.is_empty() {
                queue.next().await.result.unwrap();
            }
            assert_eq!(*observed.borrow(), accepted);
            assert_eq!(queue.bytes, 0);
        });
    }
}

#[tokio::test]
async fn select_cancellation_keeps_the_head_and_clear_drops_every_call() {
    struct Dropped(Rc<RefCell<usize>>);
    impl Drop for Dropped {
        fn drop(&mut self) {
            *self.0.borrow_mut() += 1;
        }
    }
    let dropped = Rc::new(RefCell::new(0));
    let mut queue = InputDispatch::default();
    let (release, wait) = tokio::sync::oneshot::channel::<()>();
    let head = Dropped(dropped.clone());
    queue
        .push(
            1,
            async move {
                let _head = head;
                wait.await.unwrap();
                completion()
            }
            .boxed_local(),
        )
        .unwrap();
    let tail = Dropped(dropped.clone());
    queue
        .push(
            1,
            async move {
                let _tail = tail;
                panic!("tail ran before head completed");
            }
            .boxed_local(),
        )
        .unwrap();
    for _ in 0..16 {
        tokio::select! {
            biased;
            _ = queue.next() => panic!("blocked input completed"),
            _ = std::future::ready(()) => {},
        }
        assert_eq!(queue.calls.len(), 2);
    }
    assert_eq!(*dropped.borrow(), 0);
    queue.clear();
    assert_eq!(*dropped.borrow(), 2);
    assert!(release.send(()).is_err());
    assert!(queue.is_empty());
    assert_eq!(queue.bytes, 0);
}

#[test]
fn event_capacity_rejects_explicitly_and_recovers_after_clear() {
    let mut queue = InputDispatch::default();
    for _ in 0..MAX_EVENTS {
        queue.push(0, async { completion() }.boxed_local()).unwrap();
    }
    assert!(matches!(
        queue.push(0, async { completion() }.boxed_local()),
        Err(Error::InvalidTransition(_)),
    ));
    queue.clear();
    queue
        .push(MAX_BYTES, async { completion() }.boxed_local())
        .unwrap();
    assert!(queue.push(1, async { completion() }.boxed_local()).is_err());
}

#[tokio::test]
async fn stalled_head_257th_rejection_and_progress_keep_fifo() {
    let mut queue = InputDispatch::default();
    let observed = Rc::new(RefCell::new(Vec::new()));
    let (release, wait) = tokio::sync::oneshot::channel::<()>();
    let first = observed.clone();
    queue
        .push(
            1,
            async move {
                wait.await.unwrap();
                first.borrow_mut().push(0);
                completion()
            }
            .boxed_local(),
        )
        .unwrap();
    for id in 1..MAX_EVENTS {
        let observed = observed.clone();
        queue
            .push(
                1,
                async move {
                    observed.borrow_mut().push(id);
                    completion()
                }
                .boxed_local(),
            )
            .unwrap();
    }
    assert!(queue.next().now_or_never().is_none());
    let start = queue.waiting_since.unwrap();
    assert!(
        queue
            .waiting_notice_at(start + std::time::Duration::from_millis(249))
            .is_none()
    );
    assert!(
        queue
            .waiting_notice_at(start + std::time::Duration::from_millis(250))
            .is_some()
    );
    assert!(
        queue
            .waiting_notice_at(start + std::time::Duration::from_secs(10))
            .is_none()
    );
    assert!(matches!(
        queue.push(1, async { completion() }.boxed_local()),
        Err(Error::InvalidTransition(_))
    ));
    assert!(observed.borrow().is_empty());
    release.send(()).unwrap();
    queue.next().await.result.unwrap();
    let last = observed.clone();
    queue
        .push(
            1,
            async move {
                last.borrow_mut().push(MAX_EVENTS);
                completion()
            }
            .boxed_local(),
        )
        .unwrap();
    while !queue.is_empty() {
        queue.next().await.result.unwrap();
    }
    assert_eq!(*observed.borrow(), (0..=MAX_EVENTS).collect::<Vec<_>>());
    assert_eq!(queue.bytes, 0);
    assert!(queue.kinds.is_empty());
    assert!(queue.last_progress.is_some());
}
