//! 通道控制确认时机，核对冻结发送与独立草稿。
use super::*;
use magumu_session_api::{Command, Snapshot, collaboration::*};
use proptest::prelude::*;

pub(super) fn ui(group: Id) -> Ui {
    let mut snapshot = Snapshot::default();
    snapshot.collaboration.groups.push(Group {
        id: group,
        name: format!("群{group}"),
        revision: 0,
        coordinator: group,
        members: vec![],
        member_groups: vec![],
        automatic_rules: vec![],
        automatic_sources: vec![],
        automatic_exclusions: vec![],
        paused: false,
        budget: Budget::default(),
    });
    Ui::new(snapshot)
}
proptest! {
    #![proptest_config(ProptestConfig::with_cases(12))]
    #[test]
    fn message_selection_is_window_local(group in 1u64..1_000_000) {
        let mut ui = ui(group);
        for offset in 1..=2 {
            ui.snapshot.collaboration.messages.push(GroupMessage {
                id: group + offset, group, author: Principal::User,
                text: format!("正文{offset}"), blocks: vec![], reply_to: None,
                root: group + offset, hops: 0, deliveries: vec![], created_ms: 0,
            });
        }
        ui.group_open(group).unwrap();
        let first = ui.desktop.windows().find(|w|
            matches!(ui.groups.pages.get(&w.buffer), Some(Page::Messages(_))))
            .unwrap().id;
        let second = ui.desktop.split(first, Axis::Horizontal,
            SplitSize::Percent(50)).unwrap();
        ui.desktop.viewport_mut(first).unwrap().selection = 0;
        ui.desktop.viewport_mut(second).unwrap().selection = 1;
        ui.focus_window(second).unwrap();
        let selected = |window| ui.group_window_lines(window).unwrap()
            .into_iter().map(|line| line.to_string())
            .find(|line| line.starts_with('▶')).unwrap();
        prop_assert!(selected(first).contains(&format!("#{}", group + 1)),
            "首窗口保留自己的选择");
        prop_assert!(selected(second).contains(&format!("#{}", group + 2)),
            "次窗口保留自己的选择");
    }
    #[test]
    fn named_member_group_selection_keeps_structured_identity(
        group in 1u64..1_000_000, name in "[a-z]{1,12}",
    ) {
        let mut ui = ui(group);
        ui.snapshot.collaboration.groups[0].member_groups.push(MemberGroup {
            name: name.clone(), agents: vec![],
        });
        ui.group_open(group).unwrap();
        let window = ui.desktop.focused().unwrap();
        let buffer = ui.desktop.window(window).unwrap().buffer;
        ui.group_form("group.mention").unwrap();
        ui.group_field_action("group.pick.toggle").unwrap();
        ui.group_form_command().unwrap();
        prop_assert_eq!(ui.desktop.focused(), Some(window));
        prop_assert_eq!(&ui.groups.mentions[&buffer].tokens[0].mention,
            &Mention::MemberGroup { name });
    }
    #[test]
    fn managed_submission_confirmation_and_cancellation(
        group in 1u64..u64::MAX, fail in any::<bool>(),
        cancel in any::<bool>(), edit in any::<bool>(),
    ) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all().build().unwrap();
        runtime.block_on(tokio::task::LocalSet::new().run_until(
            super::runtime_tests::exercise(group, fail, cancel, edit)));
    }
    #[test]
    fn task_advanced_fields_and_explicit_revision_refresh(
        group in 1u64..1_000_000, limit in 1u64..10_000,
    ) {
        let mut ui = ui(group);
        ui.group_open(group).unwrap();
        let window = ui.desktop.focused().unwrap();
        let mut fields = vec![Field::text("正文", "任务正文"),
            Field::text("验收", "验收条件"),
            Field::choose("执行者", vec![], false),
            Field::choose("审查者", vec![], false)];
        for _ in 0..4 { fields.push(Field::text("预算", &limit.to_string())); }
        let mut dependencies = Field::choose("依赖", vec![], true);
        dependencies.selected.push(group + 1);
        fields.push(dependencies);
        fields.push(Field::text("开始", "true"));
        let mut form = Form { kind: Kind::Task(group, group + 2), revision: 0,
            routing_revision: 0, fields, mentions: vec![], active: 0,
            window, return_focus: None };
        prop_assert!(form.command(&ui).is_err());
        form.fields[2].selected.push(group);
        let Command::Collaborate(Action::CreateTask {
            budget, dependencies, start, assignee, ..
        }) = form.command(&ui).unwrap() else { panic!("任务动作类型"); };
        prop_assert_eq!(budget.max_model_requests, Some(limit));
        prop_assert_eq!(budget.max_input_tokens, Some(limit));
        prop_assert_eq!(budget.max_output_tokens, Some(limit));
        prop_assert_eq!(budget.max_tool_calls, Some(limit));
        prop_assert_eq!(dependencies, vec![group + 1]);
        prop_assert!(start);
        prop_assert_eq!(assignee, Some(group));
        form.fields[9] = Field::text("开始", "");
        prop_assert!(matches!(form.command(&ui).unwrap(),
            Command::Collaborate(Action::CreateTask { start: false, .. })),
            "开始字段留空时保持false");
        ui.group_form("group.rename").unwrap();
        ui.insert_text("保留改名字段");
        ui.snapshot.collaboration.groups[0].revision = limit;
        ui.group_form_refresh().unwrap();
        let Command::Collaborate(Action::Rename { revision, name, .. }) =
            ui.group_form_command().unwrap().unwrap() else { panic!("改名动作类型"); };
        prop_assert_eq!(revision, limit);
        prop_assert!(name.contains("保留改名字段"));
    }
    #[test]
    fn list_uses_current_snapshot(group in 1u64..1_000_000) {
        let mut ui = ui(group);
        ui.group_list(None).unwrap();
        let mut added = ui.snapshot.collaboration.groups[0].clone();
        added.id += 1;
        ui.snapshot.collaboration.groups.push(added);
        prop_assert_eq!(ui.group_list_ids(None), vec![group, group + 1]);
        ui.group_action("group.down").unwrap();
        ui.group_action("group.open").unwrap();
        prop_assert_eq!(ui.group_context().unwrap(), group + 1);
    }
    #[test]
    fn delayed_confirmation_keeps_new_text_and_frozen_target(
        group in 1u64..u64::MAX,
        text in "[a-z]{1,24}", added in "[A-Z]{1,24}",
        close in any::<bool>(),
    ) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all().build().unwrap();
        runtime.block_on(tokio::task::LocalSet::new().run_until(async {
            let mut ui = ui(group);
            ui.group_open(group).unwrap();
            ui.insert_text(&text);
            let frozen = Submission::capture(&ui).unwrap();
            let original = frozen.buffer;
            let (entered, started) = tokio::sync::oneshot::channel();
            let (release, blocked) = tokio::sync::oneshot::channel();
            let task = tokio::task::spawn_local(async move {
                entered.send(()).unwrap();
                blocked.await.unwrap();
                frozen
            });
            started.await.unwrap();
            ui.insert_text(&added);
            if close { ui.desktop.close_window(ui.desktop.focused().unwrap()).unwrap(); }
            ui.group_open(group).unwrap();
            ui.insert_text("另一份独立草稿");
            release.send(()).unwrap();
            let frozen = task.await.unwrap();
            let command = frozen.command(&ui).unwrap();
            assert!(matches!(command, Command::Collaborate(Action::Post {
                group: target, text: body, ..
            }) if target == group && body == text));
            frozen.accepted(&mut ui);
            assert_eq!(ui.pane_ref().unwrap().editor.text, "另一份独立草稿");
            if let Some(buffer) = ui.desktop.buffer(original) {
                assert_eq!(buffer.content.pane.as_ref().unwrap().editor.text,
                    format!("{text}{added}"));
            }
        }));
    }
    #[test]
    fn paused_and_missing_group_keep_draft(group in 1u64..u64::MAX) {
        let mut ui = ui(group);
        ui.group_open(group).unwrap();
        ui.insert_text("保留消息");
        let submission = Submission::capture(&ui).unwrap();
        ui.snapshot.collaboration.groups[0].paused = true;
        prop_assert!(submission.command(&ui).is_err());
        ui.snapshot.collaboration.groups.clear();
        prop_assert!(submission.command(&ui).is_err());
        prop_assert_eq!(&ui.pane_ref().unwrap().editor.text, "保留消息");
    }
}
