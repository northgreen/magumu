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
use magumu_orchestration::{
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
            &format!("动作失败 [{}]：{failure}", failure.kind()));
        // 失败正文留在原诊断，提醒与桌面仅携带动作身份。
        prop_assert_eq!(&ui.notifications.entries.back().unwrap().label,
            "动作失败：test.action");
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
}
