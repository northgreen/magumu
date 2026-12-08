//! 全局退出键经受限控制能力中断等待中的输入观察。
use super::*;
use crate::input_dispatch::InputDispatch;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::{Terminal, backend::TestBackend};

#[tokio::test]
async fn quit_interrupts_a_full_queue_and_a_slow_input_provider() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let fixture = Fixture::mount().await;
            let probe = Rc::new(Probe::default());
            let (clock, ticks) = watch::channel(0u64);
            probe.clock.replace(Some(ticks));
            probe.deadline.set(u64::MAX);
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
            tokio::select! {
                biased;
                _ = queue.next() => panic!("slow input completed early"),
                _ = probe.entered.notified() => {},
            }
            let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
            let (keys, mut received) = tokio::sync::mpsc::channel(32);
            for character in 'b'..='y' {
                keys.try_send(KeyEvent::new(
                    KeyCode::Char(character),
                    KeyModifiers::NONE,
                ))
                .unwrap();
            }
            let mut collected = 0;
            let mut frames = 0;
            for now in 1..=24 {
                clock.send(now).unwrap();
                tokio::select! {
                    biased;
                    _ = queue.next() => panic!("slow key completed early"),
                    Some(key) = received.recv() => {
                        queue.enqueue(&fixture.desktop,
                            InputAction::Key(key)).unwrap();
                        collected += 1;
                    }
                }
                let notice = format!("Waiting for input service: frame {now}");
                fixture.desktop.input_notice(
                    crate::notifications::Level::Debug,
                    notice.clone(),
                );
                assert_eq!(fixture.desktop.state.borrow().message, notice);
                terminal.draw(|frame| fixture.desktop.draw(frame)).unwrap();
                frames += 1;
            }
            assert_eq!((collected, frames), (24, 24));
            assert_eq!(probe.key_calls.get(), 1);
            while queue
                .enqueue(
                    &fixture.desktop,
                    InputAction::Key(KeyEvent::new(
                        KeyCode::Char('z'),
                        KeyModifiers::NONE,
                    )),
                )
                .is_ok()
            {}
            queue
                .enqueue(
                    &fixture.desktop,
                    InputAction::Key(KeyEvent::new(
                        KeyCode::Char('d'),
                        KeyModifiers::CONTROL,
                    )),
                )
                .unwrap();
            let reply =
                tokio::time::timeout(Duration::from_secs(1), queue.next())
                    .await
                    .unwrap()
                    .result
                    .unwrap();
            assert!(reply.quitting);
            assert!(queue.is_empty());
            assert_eq!(probe.calls.get(), 1);
            assert_eq!(probe.key_calls.get(), 1);
            fixture.desktop.input_notice(
                crate::notifications::Level::Debug,
                "Stopping input observation".into(),
            );
            terminal.draw(|frame| fixture.desktop.draw(frame)).unwrap();
            // 实际调用沿原有 core 租约回收；释放模拟提供者后，作用域排空调用。
            clock.send(u64::MAX).unwrap();
            fixture.close().await;
        })
        .await;
}

#[tokio::test]
async fn quit_uses_current_global_binding_while_refresh_is_locked() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let fixture = Fixture::mount().await;
            let desktop = fixture.desktop.clone();
            let lock = desktop.refresh.lock().await;
            let mut queue = InputDispatch::default();
            queue
                .enqueue(&desktop, InputAction::Paste("pending draft".into()))
                .unwrap();
            tokio::select! {
                biased;
                _ = queue.next() => panic!("refresh lock was bypassed"),
                _ = std::future::ready(()) => {},
            }
            queue
                .enqueue(
                    &desktop,
                    InputAction::Key(KeyEvent::new(
                        KeyCode::Char('d'),
                        KeyModifiers::CONTROL,
                    )),
                )
                .unwrap();
            let reply =
                tokio::time::timeout(Duration::from_secs(1), queue.next())
                    .await
                    .unwrap()
                    .result
                    .unwrap();
            assert!(reply.quitting);
            assert!(queue.is_empty());
            drop(lock);
            fixture.close().await;
        })
        .await;
}
