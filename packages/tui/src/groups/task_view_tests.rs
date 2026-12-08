//! 群任务卡片沿原快照投影，保持消息隔离和窗口身份。
use super::*;
use magumu_session_api::{Task, TaskState, collaboration::*};
use proptest::prelude::*;

fn task(id: Id, title: &str, acceptance: &str, revision: u64) -> Task {
    serde_json::from_value(serde_json::json!({
        "id": id, "title": title, "assigned": id + 1,
        "state": "Running", "revision": revision, "lease": 0,
        "attempts": [], "result": null, "error": null,
        "authority": null, "acceptance": acceptance,
        "parent": null, "dependencies": [],
    }))
    .unwrap()
}
fn lines(ui: &Ui, window: WindowId) -> String {
    ui.group_window_lines(window)
        .unwrap()
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("\n")
}
fn setup(base: Id, title: &str, acceptance: &str, revision: u64) -> Ui {
    let mut ui = super::tests::ui(base);
    ui.snapshot.collaboration.messages.push(GroupMessage {
        id: base + 1,
        group: base,
        author: Principal::User,
        text: title.into(),
        blocks: vec![],
        reply_to: None,
        root: base + 1,
        hops: 0,
        deliveries: vec![],
        created_ms: 0,
    });
    ui.snapshot.collaboration.tasks.push(TaskLink {
        group: base,
        source: base + 1,
        task: base + 2,
        reviewer: Some(base + 4),
        author: Principal::User,
    });
    ui.snapshot
        .tasks
        .insert(base + 2, task(base + 2, title, acceptance, revision));
    ui.group_open(base).unwrap();
    ui
}
proptest! {
    #![proptest_config(ProptestConfig::with_cases(16))]
    #[test]
    fn task_cards_follow_canonical_state_without_mutating_ui(
        base in 1u64..1_000_000, title in "[a-z]{8,20}",
        acceptance in "[A-Z]{8,20}", revision in 1u64..1000,
    ) {
        let mut ui = setup(base, &title, &acceptance, revision);
        let first = ui.desktop.windows().find(|window|
            matches!(ui.groups.pages.get(&window.buffer),
                Some(Page::Messages(_)))).unwrap().id;
        let second = ui.desktop.split(first, Axis::Horizontal,
            SplitSize::Percent(50)).unwrap();
        ui.desktop.viewport_mut(second).unwrap().selection = 1;
        ui.focus_window(second).unwrap();
        let before = serde_json::to_value(&ui.snapshot).unwrap();
        let output = lines(&ui, first);
        prop_assert!(output.contains(&format!("任务 #{} · {title}", base + 2)),
            "显示原任务标题");
        prop_assert!(output.contains(crate::task_graph::state(
            &TaskState::Running)));
        prop_assert!(output.contains(&format!("执行者：Agent #{}", base + 3)),
            "显示原执行者");
        prop_assert!(output.contains(&format!("审查者：Agent #{}", base + 4)),
            "显示原审查者");
        prop_assert!(output.contains(&format!("验收：{acceptance}")), "显示验收");
        prop_assert!(output.contains(&format!("r{revision}")), "显示修订");
        prop_assert_eq!(&before, &serde_json::to_value(&ui.snapshot).unwrap());
        prop_assert_eq!(ui.desktop.focused(), Some(second));
        prop_assert_eq!(ui.desktop.window(second).unwrap().viewport.selection, 1);
        let task = ui.snapshot.tasks.get_mut(&(base + 2)).unwrap();
        task.state = TaskState::AwaitingReview;
        task.assigned = None;
        task.revision += 1;
        ui.snapshot.collaboration.tasks[0].reviewer = None;
        let output = lines(&ui, first);
        prop_assert!(output.contains(crate::task_graph::state(
            &TaskState::AwaitingReview)));
        prop_assert!(output.contains("执行者：待分配 · 审查者：人工验收"));
        prop_assert!(output.contains(&format!("r{}", revision + 1)), "更新修订");
    }
    #[test]
    fn task_cards_isolate_group_and_message_and_expose_missing_record(
        base in 1u64..1_000_000, title in "[a-z]{8,20}",
    ) {
        let mut ui = setup(base, &title, &title, 1);
        let window = ui.desktop.windows().find(|window|
            matches!(ui.groups.pages.get(&window.buffer),
                Some(Page::Messages(_)))).unwrap().id;
        let link = ui.snapshot.collaboration.tasks[0].clone();
        for (group, source) in [(base + 10, base + 1), (base, base + 10)] {
            ui.snapshot.collaboration.tasks[0].group = group;
            ui.snapshot.collaboration.tasks[0].source = source;
            prop_assert!(!lines(&ui, window).contains("任务 #"));
        }
        ui.snapshot.collaboration.tasks[0] = link;
        ui.snapshot.tasks.remove(&(base + 2));
        prop_assert!(lines(&ui, window).contains(
            &format!("任务 #{} · 任务记录缺失", base + 2)), "显示缺失记录");
    }
}
