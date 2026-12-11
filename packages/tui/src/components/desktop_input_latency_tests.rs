//! 使用人工推进的服务时钟，验证真实 core 输入服务的迟滞行为。
use super::*;
use crate::input_dispatch::InputDispatch;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::{Terminal, backend::TestBackend};

#[tokio::test]
async fn mouse_motion_flood_bypasses_native_queue_but_preserves_provider() {
    use crossterm::event::{MouseEvent, MouseEventKind};
    tokio::task::LocalSet::new()
        .run_until(async {
            let fixture = Fixture::mount().await;
            let mut queue = InputDispatch::default();
            let moved = InputAction::Mouse(MouseEvent {
                kind: MouseEventKind::Moved,
                column: 5,
                row: 5,
                modifiers: KeyModifiers::NONE,
            });
            // 先刷新服务图，后续只读检查沿当前发现快照。
            fixture.desktop.dispatch(InputAction::State).await.unwrap();
            for _ in 0..1536 {
                assert!(!crate::enqueue_input(
                    &mut queue,
                    &fixture.desktop,
                    moved.clone(),
                ));
            }
            assert!(queue.is_empty());
            let probe = Rc::new(Probe::default());
            let (clock, ticks) = watch::channel(0u64);
            probe.clock.replace(Some(ticks));
            probe.deadline.set(1);
            replace_input(&fixture, probe.clone()).await;
            queue.enqueue(&fixture.desktop, moved.clone()).unwrap();
            tokio::select! {
                biased;
                _ = queue.next() => panic!("provider completed early"),
                _ = probe.entered.notified() => {},
            }
            for _ in 1..256 {
                queue.enqueue(&fixture.desktop, moved.clone()).unwrap();
            }
            let error = queue.enqueue(&fixture.desktop, moved).unwrap_err();
            assert!(matches!(error, Error::InvalidTransition(_)));
            let state = fixture.desktop.state();
            let before = state.borrow().notification_messages().len();
            let failure_revision =
                state.borrow().failure_notification_revision();
            for _ in 0..32 {
                queue.rejected(&fixture.desktop, &error);
            }
            assert_eq!(
                state.borrow().failure_notification_revision(),
                failure_revision
            );
            assert_eq!(
                state.borrow().notification_messages().len(),
                before + 1
            );
            assert!(
                state
                    .borrow()
                    .notification_messages()
                    .back()
                    .unwrap()
                    .message
                    .contains("32")
            );
            clock.send(1).unwrap();
            queue.next().await.result.unwrap();
            queue.progressed(&fixture.desktop);
            assert!(
                !state
                    .borrow()
                    .notification_messages()
                    .back()
                    .unwrap()
                    .message
                    .contains("已恢复")
            );
            // 半容量以内才结束本轮过载，恢复继续更新原来的记录。
            for _ in 0..127 {
                queue.next().await.result.unwrap();
                queue.progressed(&fixture.desktop);
            }
            assert_eq!(
                state.borrow().notification_messages().len(),
                before + 1
            );
            assert!(
                state
                    .borrow()
                    .notification_messages()
                    .back()
                    .unwrap()
                    .message
                    .contains("已恢复")
            );
            assert_eq!(
                state.borrow().notification_messages().back().unwrap().level,
                crate::notifications::Level::Info
            );
            queue.clear();
            fixture.close().await;
        })
        .await;
}

#[tokio::test]
async fn overload_does_not_consume_an_independent_provider_failure() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let fixture = Fixture::mount().await;
            let probe = Rc::new(Probe::default());
            let (clock, ticks) = watch::channel(0u64);
            probe.clock.replace(Some(ticks));
            probe.deadline.set(1);
            probe.failure.set(3);
            replace_input(&fixture, probe.clone()).await;
            let mut queue = InputDispatch::default();
            queue
                .enqueue(&fixture.desktop, InputAction::Notice("head".into()))
                .unwrap();
            tokio::select! {
                biased;
                _ = queue.next() => panic!("队首须等待人工时钟"),
                _ = probe.entered.notified() => {},
            }
            for _ in 1..256 {
                queue
                    .enqueue(
                        &fixture.desktop,
                        InputAction::Notice("tail".into()),
                    )
                    .unwrap();
            }
            let state = fixture.desktop.state();
            let before = state.borrow().notification_messages().len();
            let error = queue
                .enqueue(
                    &fixture.desktop,
                    InputAction::Notice("rejected".into()),
                )
                .unwrap_err();
            queue.rejected(&fixture.desktop, &error);
            clock.send(1).unwrap();
            assert!(queue.next().await.result.is_err());
            {
                let state = state.borrow();
                assert_eq!(state.notification_messages().len(), before + 2);
                assert!(
                    state
                        .notification_messages()
                        .back()
                        .unwrap()
                        .message
                        .contains("probe input failed")
                );
            }
            queue.clear();
            fixture.close().await;
        })
        .await;
}

#[tokio::test]
async fn dispatch_failure_consumes_the_existing_notification_revision() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let fixture = Fixture::mount().await;
            fixture.desktop.dispatch(InputAction::State).await.unwrap();
            let state = fixture.desktop.state();
            let before = state.borrow().failure_notification_revision();
            let messages = state.borrow().notification_messages().len();
            let mut queue = InputDispatch::default();
            queue
                .enqueue(
                    &fixture.desktop,
                    InputAction::Invoke {
                        action: "ui.input.missing-test-action".into(),
                        args: serde_json::Value::Null,
                    },
                )
                .unwrap();
            assert!(queue.next().await.result.is_err());
            assert_eq!(
                state.borrow().failure_notification_revision(),
                before + 1
            );
            assert_eq!(
                state.borrow().notification_messages().len(),
                messages + 1
            );
            fixture.close().await;
        })
        .await;
}

#[tokio::test]
async fn pending_key_is_a_motion_routing_barrier_with_terminal_enabled() {
    use crossterm::event::{MouseEvent, MouseEventKind};
    tokio::task::LocalSet::new()
        .run_until(async {
            let fixture = Fixture::mount().await;
            fixture
                .desktop
                .configure_terminal(crate::embedded_terminal::Settings {
                    enabled: true,
                    ..Default::default()
                })
                .await
                .unwrap();
            fixture.desktop.dispatch(InputAction::State).await.unwrap();
            let mut queue = InputDispatch::default();
            let moved = InputAction::Mouse(MouseEvent {
                kind: MouseEventKind::Moved,
                column: 5,
                row: 5,
                modifiers: KeyModifiers::NONE,
            });
            queue.enqueue(&fixture.desktop, moved.clone()).unwrap();
            assert!(queue.is_empty());
            queue
                .enqueue(
                    &fixture.desktop,
                    InputAction::Key(KeyEvent::new(
                        KeyCode::Char('t'),
                        KeyModifiers::ALT,
                    )),
                )
                .unwrap();
            for _ in 0..1536 {
                queue.enqueue(&fixture.desktop, moved.clone()).unwrap();
            }
            // 第二项尚未执行，不能依据当前输入窗口消除移动。
            assert_eq!(queue.len(), 2);
            queue.clear();
            fixture.close().await;
        })
        .await;
}

#[tokio::test]
async fn pending_prepare_queued_wheel_resize_preserves_latest_reader() {
    use composition_host::compute::ComputePool;
    use crossterm::event::{MouseEvent, MouseEventKind};
    use ratatui::layout::Rect;

    tokio::task::LocalSet::new().run_until(async {
        let fixture = Fixture::mount().await;
        let state = fixture.desktop.state();
        let wide = Rect::new(0, 0, 120, 24);
        let narrow = Rect::new(0, 0, 80, 24);
        let (buffer, window) = {
            let mut ui = state.borrow_mut();
            let tab = ui.desktop.create_tab("resize-reader");
            ui.desktop.select_tab(tab).unwrap();
            let mut content = crate::AppBuffer::extension();
            content.kind = crate::BufferKind::Conversation;
            content.lines = (0..320).map(|line| {
                crate::scene::text::Line::raw(format!("LINE {line:04}"))
            }).collect();
            let buffer = ui.desktop.create_buffer("reader", content);
            let window = ui.desktop.add_tiled(tab, buffer, true).unwrap();
            crate::render::begin_prepare(&mut ui, wide);
            (buffer, window)
        };
        let pool = ComputePool::new(1, 1, 4, 1_048_576).unwrap();
        crate::render::layout_jobs::prepare(&pool, &state, wide)
            .await.unwrap();
        let tail = state.borrow().desktop.window(window).unwrap()
            .viewport.scroll;
        assert!(tail > 30);

        // 保持旧宽度 Prepare 在计算池内等待，用通道控制完成顺序。
        let (entered, ready) = tokio::sync::oneshot::channel();
        let (release, wait) = tokio::sync::oneshot::channel();
        let occupied_pool = pool.clone();
        let worker = tokio::spawn(async move {
            occupied_pool.run(0, move || {
                entered.send(()).unwrap();
                wait.blocking_recv().unwrap();
            }).await.unwrap();
        });
        ready.await.unwrap();
        state.borrow_mut().desktop.buffer_mut(buffer).unwrap().revision += 1;
        let preparing = crate::render::layout_jobs::prepare(&pool, &state, wide);
        tokio::pin!(preparing);
        tokio::select! {
            biased;
            result = &mut preparing => panic!("Prepare 提前完成：{result:?}"),
            _ = std::future::ready(()) => {},
        }
        assert_eq!(pool.status().waiting, 1);

        let probe = Rc::new(Probe::default());
        let (clock, ticks) = watch::channel(0u64);
        probe.clock.replace(Some(ticks));
        probe.deadline.set(1);
        replace_input(&fixture, probe.clone()).await;
        let mut queue = InputDispatch::default();
        for _ in 0..10 {
            queue.enqueue(&fixture.desktop, InputAction::Mouse(MouseEvent {
                kind: MouseEventKind::ScrollUp,
                column: 3,
                row: 3,
                modifiers: KeyModifiers::NONE,
            })).unwrap();
        }
        tokio::select! {
            biased;
            _ = queue.next() => panic!("滚轮输入提前完成"),
            _ = probe.entered.notified() => {},
        }
        clock.send(1).unwrap();
        while !queue.is_empty() {
            queue.next().await.result.unwrap();
        }
        let reader = state.borrow().desktop.window(window).unwrap()
            .viewport.scroll;
        assert!(reader < tail);
        assert!(!state.borrow().desktop.window(window).unwrap().viewport.follow);
        let old_bounds = state.borrow().scroll_bounds[&window];

        // 模拟 resize 到达后，已有视口准备/部分窗口提交先完成。
        // 新宽度索引尚未提交，不能据此推断正文为空或重新启用 follow。
        crate::render::begin_prepare(&mut state.borrow_mut(), narrow);
        crate::render::finish_prepare(&mut state.borrow_mut(), narrow);
        assert_eq!(state.borrow().desktop.window(window).unwrap()
            .viewport.scroll, reader);
        assert!(!state.borrow().desktop.window(window).unwrap().viewport.follow);
        assert_eq!(state.borrow().scroll_bounds[&window], old_bounds);

        release.send(()).unwrap();
        preparing.await.unwrap();
        worker.await.unwrap();
        crate::render::layout_jobs::prepare(&pool, &state, narrow)
            .await.unwrap();
        assert_eq!(state.borrow().desktop.window(window).unwrap()
            .viewport.scroll, reader);
        assert!(!state.borrow().desktop.window(window).unwrap().viewport.follow);
        assert_ne!(state.borrow().scroll_bounds[&window].1, old_bounds.1);
        fixture.close().await;
    }).await;
}

#[tokio::test]
async fn slow_managed_input_keeps_collecting_events_and_drawing() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let fixture = Fixture::mount().await;
            assert!(fixture.desktop.state.borrow().focused_editable());
            let probe = Rc::new(Probe::default());
            let (clock, ticks) = watch::channel(0u64);
            probe.clock.replace(Some(ticks));
            probe.deadline.set(10_000);
            replace_input(&fixture, probe.clone()).await;
            let mut queue = InputDispatch::default();
            queue
                .enqueue(
                    &fixture.desktop,
                    InputAction::Key(KeyEvent::new(
                        KeyCode::Char('a'),
                        KeyModifiers::NONE,
                    )),
                )
                .unwrap();
            // 确认调用已通过当前绑定进入真实输入提供者。
            tokio::select! {
                biased;
                _ = queue.next() => panic!("slow input completed early"),
                _ = probe.entered.notified() => {},
            }
            let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
            let (keys, mut received) = tokio::sync::mpsc::channel(32);
            let mut expected = String::from('a');
            for character in 'b'..='y' {
                expected.push(character);
                keys.try_send(KeyEvent::new(
                    KeyCode::Char(character),
                    KeyModifiers::NONE,
                ))
                .unwrap();
            }
            let mut collected = 0;
            let mut frames = 0;
            // 此时钟只推进模拟服务延迟；每帧先轮询真实调用，再接收新输入。
            for now in 1..=24 {
                clock.send(now).unwrap();
                tokio::select! {
                    biased;
                    _ = queue.next() => panic!("slow input completed early"),
                    Some(key) = received.recv() => {
                        queue.enqueue(&fixture.desktop,
                            InputAction::Key(key)).unwrap();
                        collected += 1;
                    }
                }
                terminal.draw(|frame| fixture.desktop.draw(frame)).unwrap();
                frames += 1;
                // 同步修改 UI，核验等待中的调用已经释放 RefCell 借用。
                fixture.desktop.input_notice(
                    crate::notifications::Level::Debug,
                    format!("waiting frame {frames}"),
                );
            }
            assert_eq!(collected, 24);
            assert_eq!(frames, 24);
            assert_eq!(probe.calls.get(), 1);
            clock.send(10_000).unwrap();
            while !queue.is_empty() {
                queue.next().await.result.unwrap();
            }
            assert_eq!(probe.calls.get(), 25);
            assert_eq!(probe.key_calls.get(), 25);
            assert_eq!(
                fixture
                    .desktop
                    .state
                    .borrow()
                    .pane_ref()
                    .unwrap()
                    .editor
                    .text,
                expected
            );
            assert!(fixture.client.snapshot().await.unwrap().runs.is_empty());
            fixture.close().await;
        })
        .await;
}

#[tokio::test]
async fn service_refresh_lock_does_not_block_collection_or_borrow_ui() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let fixture = Fixture::mount().await;
            let desktop = fixture.desktop.clone();
            let lock = desktop.refresh.lock().await;
            let mut queue = InputDispatch::default();
            queue
                .enqueue(&desktop, InputAction::Notice("pending".into()))
                .unwrap();
            for index in 0..32 {
                tokio::select! {
                    biased;
                    _ = queue.next() => panic!("refresh lock was bypassed"),
                    _ = std::future::ready(()) => {},
                }
                queue
                    .enqueue(
                        &desktop,
                        InputAction::Notice(format!("later-{index}")),
                    )
                    .unwrap();
                desktop.input_notice(
                    crate::notifications::Level::Debug,
                    format!("still drawing {index}"),
                );
            }
            // 会话开始回收作用域之前，先清空队列并取消观察。
            queue.clear();
            drop(lock);
            desktop.dispatch(InputAction::State).await.unwrap();
            assert_eq!(desktop.state.borrow().message, "still drawing 31");
            fixture.close().await;
        })
        .await;
}
