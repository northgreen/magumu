//! 使用随机身份核对生产快照、增量、绘制与导航。
use super::*;

#[test]
fn nested_command_panel_failure_notifies_once() {
    let mut ui = Ui::new(Default::default());
    crate::actions::execute(
        &mut ui,
        "ui.command.panel",
        &serde_json::Value::Null,
    )
    .unwrap();
    let window = ui.desktop.focused().unwrap();
    let buffer = ui.desktop.window(window).unwrap().buffer;
    ui.desktop.buffer_mut(buffer).unwrap().content.query =
        "ui.window.split :: {\"axis\":\"invalid\"}".into();
    let before = ui.failure_notification_revision();
    assert!(
        crate::actions::execute(
            &mut ui,
            "palette.submit",
            &serde_json::Value::Null,
        )
        .is_err()
    );
    assert_eq!(ui.failure_notification_revision(), before + 1);
    assert!(ui.message.contains("动作失败"));
}
use crate::components::desktop::{InputAction, dispatch};
use magumu_session_api::{
    Agent, Event, EventKind, ExecutionSubject, Interaction, InteractionKind,
    Run, RunState,
};
use proptest::prelude::*;

fn agent(id: Id) -> Agent {
    Agent {
        id,
        name: format!("agent-{id}"),
        role: "reviewer".into(),
        model: "demo".into(),
        workspace: "/tmp".into(),
        session: id,
        current: None,
        queue: vec![],
        revision: 1,
        enabled: true,
        backend: None,
    }
}
fn run(id: Id, agent: Id) -> Run {
    Run {
        id,
        agent,
        task: id,
        subject: ExecutionSubject::Task(id),
        lease: 1,
        state: RunState::Generating,
        prompt: String::new(),
        tools: vec![],
        text: String::new(),
        error: None,
        steps: 1,
        input_tokens: 0,
        output_tokens: 0,
        requests: vec![],
    }
}
proptest! {
    #[test]
    fn shutdown_keeps_notifications_closed_and_history_available(
        focused in any::<bool>(), text in "[a-z]{1,30}",
    ) {
        use crate::configuration::{
            DesktopNotificationPolicy as Policy, NotificationSettings,
        };
        for policy in [Policy::Always, Policy::Never, Policy::Unfocused] {
            let mut ui = Ui::new(Snapshot::default());
            ui.configure_notifications(NotificationSettings { desktop: policy });
            ui.terminal_focus_changed(focused);
            ui.notify(Level::Debug, &text);
            let shutdown = ui.notifications.shutdown();
            ui.notify(Level::Error, format!("retiring: {text}"));
            prop_assert_eq!(ui.notifications.platform.submitted, 0);
            prop_assert_eq!(ui.notification_messages().len(), 2);
            prop_assert_eq!(ui.notifications.entries.len(), 1);
            drop(shutdown);
        }
    }
    #[test]
    fn desktop_policy_preserves_ui_and_history(
        focused in any::<bool>(), id in 10u64..100_000,
        text in "[a-z]{1,30}",
    ) {
        use crate::configuration::{
            DesktopNotificationPolicy as Policy, NotificationSettings,
        };
        for policy in [Policy::Always, Policy::Never, Policy::Unfocused] {
            let mut ui = Ui::new(Snapshot::default());
            ui.configure_notifications(NotificationSettings { desktop: policy });
            ui.terminal_focus_changed(focused);
            for level in [Level::Info, Level::Warning, Level::Error] {
                ui.notify(level, &text);
            }
            let allowed = policy == Policy::Always
                || (policy == Policy::Unfocused && !focused);
            prop_assert_eq!(ui.notifications.platform.submitted,
                if allowed { 3 } else { 0 });
            prop_assert_eq!(ui.notifications.entries.len(), 3);
            prop_assert_eq!(ui.notification_messages().len(), 3);
            let (level, receipt) = crate::confirmation_notice(id);
            prop_assert_eq!(level, Level::Debug);
            ui.notify(level, receipt);
            prop_assert_eq!(ui.notifications.entries.len(), 3);
            prop_assert_eq!(ui.notification_messages().len(), 4);
            prop_assert_eq!(ui.notifications.platform.submitted,
                if allowed { 3 } else { 0 });
        }
    }
    #[test]
    fn bubble_levels_have_distinct_visible_labels(
        text in "[a-z]{1,12}", id in 10u64..100_000,
    ) {
        let mut ui = Ui::new(Snapshot::default());
        ui.last_area = ratatui::layout::Rect::new(0, 0, 100, 30);
        ui.notify(Level::Debug, &text);
        prop_assert!(ui.notification_rect().is_empty());
        let target = Target::Mail(id, id);
        let mut terminal = ratatui::Terminal::new(
            ratatui::backend::TestBackend::new(100, 30)).unwrap();
        let mut rows = Vec::new();
        for (level, label) in [
            (Level::Info, "提示"),
            (Level::Warning, "警告"),
            (Level::Error, "错误"),
        ] {
            ui.notify_target(level, &text, target);
            terminal.draw(|frame| ui.render_notifications(frame)).unwrap();
            let popup = ui.notification_rect();
            let screen = terminal.backend().buffer();
            let row = (popup.x + 2..popup.right() - 2)
                .map(|x| screen[(x, popup.y + 1)].symbol().to_owned())
                .collect::<Vec<_>>();
            let mut expected = ratatui::buffer::Buffer::empty(
                ratatui::layout::Rect::new(0, 0, popup.width - 4, 1));
            expected.set_string(0, 0, format!("● {label}：{text}"),
                ratatui::style::Style::default());
            prop_assert_eq!(&row, &expected.content.iter()
                .map(|cell| cell.symbol().to_owned()).collect::<Vec<_>>());
            prop_assert_eq!(ui.notifications.entries.back().unwrap().target,
                target);
            rows.push(row);
        }
        prop_assert_ne!(&rows[0], &rows[1]);
        prop_assert_ne!(&rows[1], &rows[2]);
        prop_assert_ne!(&rows[0], &rows[2]);
        prop_assert_eq!(ui.notifications.platform.submitted, 1);
    }
    #[test]
    fn notifications_expired_run_realerts_for_new_phase_and_failure(
        id in 10u64..100_000, chunks in 2usize..50,
    ) {
        let mut snapshot = Snapshot::default();
        snapshot.runs.insert(id, run(id, id));
        let mut ui = Ui::new(snapshot);
        ui.notify_stream_message(id, id);
        prop_assert_eq!(ui.notifications.platform.submitted, 1);
        ui.notifications.entries.back_mut().unwrap().visible_until =
            std::time::Instant::now();
        for _ in 0..chunks { ui.notify_stream_message(id, id); }
        prop_assert_eq!(ui.notifications.visible().count(), 0);
        prop_assert_eq!(ui.notifications.platform.submitted, 1);
        let mut next = ui.snapshot.clone();
        let next_run = next.runs.get_mut(&id).unwrap();
        next_run.steps += 1;
        next_run.text = "next model step".into();
        ui.update(next.clone());
        prop_assert_eq!(ui.notifications.visible().count(), 1);
        prop_assert_eq!(ui.notifications.platform.submitted, 2);
        ui.update(next.clone());
        prop_assert_eq!(ui.notifications.platform.submitted, 2);
        ui.notifications.entries.back_mut().unwrap().visible_until =
            std::time::Instant::now();
        next.runs.get_mut(&id).unwrap().state = RunState::Failed;
        ui.update(next.clone());
        prop_assert_eq!(ui.notifications.visible().count(), 1);
        prop_assert_eq!(ui.notifications.platform.submitted, 3);
        prop_assert!(ui.notifications.entries.back().unwrap().label.contains("执行失败"));
        ui.update(next);
        prop_assert_eq!(ui.notifications.entries.len(), 1);
        prop_assert_eq!(ui.notifications.platform.submitted, 3);
    }
    #[test]
    fn notifications_snapshot_stream_failure_focus_and_route(
        id in 10u64..100_000, chunks in 2usize..50,
        text in "[a-zA-Z0-9]{1,80}",
    ) {
        let mut snapshot = Snapshot::default();
        snapshot.agents.insert(id, agent(id));
        snapshot.agents.insert(id + 1, agent(id + 1));
        snapshot.runs.insert(id, run(id, id));
        snapshot.runs.insert(id + 1, run(id + 1, id + 1));
        let mut ui = Ui::new(snapshot.clone());
        let focus = ui.desktop.focused();
        // 前台与后台都进入同一生产增量入口。
        for sequence in 1..=chunks as u64 {
            dispatch(&mut ui, InputAction::TextDeltas(vec![Event {
                sequence, kind: EventKind::TextDelta {
                    run: id + sequence % 2, text: text.clone(),
                },
            }])).unwrap();
        }
        prop_assert_eq!(ui.notifications.entries.len(), 2);
        prop_assert_eq!(ui.desktop.focused(), focus);
        // 增量后的权威重同步保持同一组身份。
        snapshot = ui.snapshot.clone();
        ui.update(snapshot.clone());
        ui.update(snapshot.clone());
        prop_assert_eq!(ui.notifications.entries.len(), 2);
        ui.open_notification(Target::Message(id + 1, id + 1)).unwrap();
        prop_assert_eq!(ui.focused_agent(), Some(id + 1));
        let focus = ui.desktop.focused();
        let failure = Error::InvalidTransition(text.clone());
        ui.notify_action_failure("test.action", &failure);
        prop_assert_eq!(ui.desktop.focused(), focus);
        prop_assert_eq!(&ui.message,
            &format!("动作失败：test.action [{}]：{failure}", failure.kind()));
        // 气泡、历史和最近诊断镜像保留相同完整错误。
        prop_assert_eq!(&ui.notifications.entries.back().unwrap().label,
            &ui.message);
        prop_assert_eq!(&ui.notification_messages().back().unwrap().message,
            &ui.message);
        for request in [id - 1, id] {
            snapshot.interactions.insert(request, Interaction {
                id: request, agent: id, task: id, run: id, lease: 1,
                kind: InteractionKind::Approval {
                    tool: "fs.read".into(), arguments: serde_json::json!({}),
                }, answer: None, expired: false,
            });
        }
        ui.update(snapshot.clone());
        let count = ui.notifications.entries.len();
        ui.update(snapshot.clone());
        prop_assert_eq!(ui.notifications.entries.len(), count);
        ui.focus_editor().unwrap();
        let input = ui.desktop.focused().unwrap();
        let input_buffer = ui.desktop.window(input).unwrap().buffer;
        let input_selection = chunks + 2;
        ui.desktop.viewport_mut(input).unwrap().selection = input_selection;
        ui.desktop.buffer_mut(input_buffer).unwrap().content.pane
            .as_mut().unwrap().completion.selected = input_selection;
        let target = ui.default_view_window.unwrap();
        prop_assert_ne!(input, target);
        ui.open_notification(Target::Request(id)).unwrap();
        let window = ui.desktop.window(target).unwrap();
        prop_assert_eq!(ui.desktop.buffer(window.buffer).unwrap()
            .content.kind, crate::workspace::BufferKind::Inbox);
        prop_assert_eq!(window.viewport.selection, 1);
        prop_assert_eq!(ui.desktop.focused(), Some(input));
        prop_assert_eq!(ui.desktop.window(input).unwrap().buffer, input_buffer);
        prop_assert_eq!(ui.desktop.window(input).unwrap().viewport.selection,
            input_selection);
        prop_assert!(ui.snapshot.interactions[&id].answer.is_none());
        snapshot.interactions.get_mut(&id).unwrap().expired = true;
        ui.update(snapshot);
        prop_assert!(ui.open_notification(Target::Request(id)).is_err());
        prop_assert!(!ui.notifications.entries.iter()
            .any(|e| e.target == Target::Request(id)));
        prop_assert!(ui.notification_messages().iter()
            .any(|record| record.target == Some(Target::Request(id))));
        // 渲染及点击消费同一右上几何，绘制保持焦点。
        ui.last_area = ratatui::layout::Rect::new(0, 0, 100, 30);
        let mut terminal = ratatui::Terminal::new(
            ratatui::backend::TestBackend::new(100, 30)).unwrap();
        let focus = ui.desktop.focused();
        terminal.draw(|frame| ui.render_notifications(frame)).unwrap();
        prop_assert_eq!(ui.desktop.focused(), focus);
        let popup = ui.notification_rect();
        let screen = terminal.backend().buffer();
        prop_assert_eq!(screen[(popup.x, popup.y)].symbol(), "╭");
        prop_assert_eq!(screen[(popup.right() - 1, popup.y)].symbol(), "╮");
        prop_assert_eq!(
            screen[(popup.x, popup.bottom() - 1)].symbol(), "╰");
        prop_assert_eq!(
            screen[(popup.right() - 1, popup.bottom() - 1)].symbol(), "╯");
        prop_assert!(!ui.notification_click(popup.x, popup.y));
        prop_assert!(ui.notification_click(popup.right() - 2, popup.y + 1));
        prop_assert_eq!(ui.desktop.focused(), focus);
        ui.close_window(target).unwrap();
        prop_assert!(matches!(
            ui.open_notification(Target::Request(id - 1)),
            Err(Error::InvalidTransition(_))
        ));
        prop_assert_eq!(ui.desktop.focused(), Some(input));
        prop_assert_eq!(ui.desktop.window(input).unwrap().buffer, input_buffer);
        prop_assert_eq!(ui.desktop.window(input).unwrap().viewport.selection,
            input_selection);
    }
    #[test]
    fn notifications_capacity_is_bounded(count in 33usize..150) {
        let mut ui = Ui::new(Snapshot::default());
        for _ in 0..count {
            ui.notify_action_failure("action", &Error::Unknown("detail".into()));
        }
        prop_assert_eq!(ui.notifications.entries.len(), CAPACITY);
    }
    #[test]
    fn debug_only_updates_history_and_diagnostic_mirror(
        text in ".{1,120}", count in 1usize..50,
    ) {
        let mut ui = Ui::new(Snapshot::default());
        let status = ui.desktop_notification_status();
        for index in 0..count {
            ui.notify(Level::Debug, format!("{text} #{index}"));
        }
        prop_assert_eq!(ui.notifications.entries.len(), 0);
        prop_assert_eq!(ui.notifications.platform.submitted, 0);
        prop_assert_eq!(ui.desktop_notification_status(), status);
        prop_assert_eq!(ui.notification_messages().len(), count);
        prop_assert_eq!(ui.notification_messages_revision(), count as u64);
        prop_assert_eq!(&ui.message,
            &crate::render::safe(&format!("{text} #{}", count - 1)));
        prop_assert!(ui.notification_messages().iter().all(|record| {
            record.level == Level::Debug && record.target.is_none()
        }), "调试通知必须保留等级且没有跳转目标");
    }
    #[test]
    fn history_has_independent_capacity_and_stable_ids(
        count in 257usize..700, text in ".{1,40}",
    ) {
        let mut ui = Ui::new(Snapshot::default());
        for index in 0..count {
            ui.notify(Level::Debug, format!("{text} #{index}"));
        }
        let history = ui.notification_messages();
        prop_assert_eq!(history.len(), 256);
        prop_assert_eq!(history.front().unwrap().id, (count - 255) as u64);
        prop_assert_eq!(history.back().unwrap().id, count as u64);
        prop_assert_eq!(ui.notification_messages_revision(), count as u64);
        prop_assert_eq!(ui.notifications.visible().count(), 0);
    }
    #[test]
    fn target_dedup_updates_history_without_resending(
        id in 10u64..100_000, text in "[a-z]{1,40}",
    ) {
        let mut ui = Ui::new(Snapshot::default());
        let target = Target::Mail(id, id);
        ui.notify_target(Level::Info, &text, target);
        let record_id = ui.notification_messages().back().unwrap().id;
        let revision = ui.notification_messages_revision();
        ui.notify_target(Level::Info, &text, target);
        prop_assert_eq!(ui.notification_messages_revision(), revision);
        ui.notify_target(Level::Warning, format!("{text}!"), target);
        prop_assert_eq!(ui.notification_messages().len(), 1);
        prop_assert_eq!(ui.notification_messages().back().unwrap().id, record_id);
        prop_assert_eq!(ui.notification_messages().back().unwrap().level,
            Level::Warning);
        prop_assert_eq!(ui.notification_messages_revision(), revision + 1);
        prop_assert_eq!(ui.notifications.platform.submitted, 1);
    }
    #[test]
    fn answered_request_retires_bubble_and_preserves_history(
        id in 10u64..100_000,
    ) {
        let mut ui = Ui::new(Snapshot::default());
        let mut snapshot = ui.snapshot.clone();
        snapshot.interactions.insert(id, Interaction {
            id, agent: id, task: id, run: id, lease: 1,
            kind: InteractionKind::Approval {
                tool: "fs.read".into(), arguments: serde_json::json!({}),
            }, answer: None, expired: false,
        });
        ui.update(snapshot.clone());
        let records = ui.notification_messages().clone();
        let revision = ui.notification_messages_revision();
        snapshot.interactions.get_mut(&id).unwrap().answer =
            Some("true".into());
        ui.update(snapshot);
        prop_assert_eq!(ui.notifications.visible().count(), 0);
        prop_assert_eq!(ui.notification_messages(), &records);
        prop_assert_eq!(ui.notification_messages_revision(), revision);
        prop_assert!(ui.open_notification(Target::Request(id)).is_err());
    }
    #[test]
    fn run_failure_keeps_full_terminal_safe_detail(
        id in 10u64..100_000, text in ".{1,120}",
    ) {
        let mut ui = Ui::new(Snapshot::default());
        let mut snapshot = ui.snapshot.clone();
        let mut execution = run(id, id);
        execution.state = RunState::Failed;
        execution.error = Some(magumu_session_api::Error::Protocol(
            format!("{text}\u{1b}[31m"),
        ));
        let detail = execution.error.as_ref().unwrap().to_string();
        snapshot.runs.insert(id, execution);
        ui.update(snapshot.clone());
        let record = ui.notification_messages().back().unwrap();
        prop_assert_eq!(record.level, Level::Error);
        prop_assert_eq!(record.target, Some(Target::Message(id, id)));
        prop_assert!(record.message.contains(
            &crate::render::safe(&detail)),
            "失败通知必须保留经过终端安全处理的完整错误详情");
        prop_assert_eq!(&ui.notifications.entries.back().unwrap().label,
            &record.message);
        let revision = ui.notification_messages_revision();
        ui.update(snapshot);
        prop_assert_eq!(ui.notification_messages_revision(), revision);
    }
    #[test]
    fn generic_retries_do_not_resend_or_reopen_expired_bubbles(
        text in ".{1,120}", count in 2usize..100,
    ) {
        let mut ui = Ui::new(Snapshot::default());
        ui.notify(Level::Error, text.clone());
        ui.notifications.entries.back_mut().unwrap().visible_until =
            std::time::Instant::now();
        let revision = ui.notification_messages_revision();
        for _ in 0..count {
            ui.notify(Level::Error, text.clone());
        }
        prop_assert_eq!(ui.notification_messages().len(), 1);
        prop_assert_eq!(ui.notification_messages_revision(), revision);
        prop_assert_eq!(ui.notifications.platform.submitted, 1);
        prop_assert_eq!(ui.notifications.visible().count(), 0);
        ui.notify(Level::Warning, text);
        prop_assert_eq!(ui.notification_messages().len(), 2);
        prop_assert_eq!(ui.notifications.platform.submitted, 2);
    }
    #[test]
    fn oversized_unicode_diagnostics_have_explicit_bounded_truncation(
        count in 6_000usize..12_000,
    ) {
        let mut ui = Ui::new(Snapshot::default());
        ui.notify(Level::Error, "错".repeat(count));
        let message = &ui.notification_messages().back().unwrap().message;
        prop_assert!(message.len() <= 16 * 1024);
        prop_assert!(message.ends_with("[通知正文已截断]"));
        prop_assert_eq!(&ui.message, message);
        prop_assert_eq!(&ui.notifications.entries.back().unwrap().label,
            message);
    }
    #[test]
    fn business_updates_restore_history_evicted_by_debug_messages(
        id in 10u64..100_000, count in 257usize..400,
    ) {
        let mut ui = Ui::new(Snapshot::default());
        let target = Target::Mail(id, id);
        ui.notify_target(Level::Info, format!("mail #{id}"), target);
        let original_id = ui.notifications.entries.back().unwrap().history_id;
        ui.notifications.entries.back_mut().unwrap().visible_until =
            std::time::Instant::now();
        for index in 0..count {
            ui.notify(Level::Debug, format!("debug #{index}"));
        }
        prop_assert!(ui.notification_messages().iter()
            .all(|record| record.id != original_id));
        let revision = ui.notification_messages_revision();
        ui.notify_target(Level::Info, format!("mail #{id} updated"), target);
        let record = ui.notification_messages().back().unwrap();
        prop_assert_eq!(record.target, Some(target));
        prop_assert!(record.id > original_id);
        prop_assert_eq!(ui.notifications.entries.back().unwrap().history_id,
            record.id);
        prop_assert_eq!(ui.notification_messages_revision(), revision + 1);
        prop_assert_eq!(ui.notifications.platform.submitted, 1);
        prop_assert_eq!(ui.notifications.visible().count(), 0);
        prop_assert_eq!(ui.notification_messages().len(), 256);
    }
}
