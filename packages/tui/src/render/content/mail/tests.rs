use super::*;
use magumu_session_api::{Agent, Snapshot};

fn fixture() -> Ui {
    let mut snapshot = Snapshot::default();
    for (id, name) in [(1, "Builder"), (2, "Reviewer")] {
        snapshot.agents.insert(
            id,
            Agent {
                id,
                name: name.into(),
                role: "reviewer".into(),
                model: "local".into(),
                workspace: std::env::temp_dir(),
                session: id + 10,
                current: None,
                queue: vec![],
                revision: 0,
                enabled: true,
                backend: None,
            },
        );
    }
    snapshot.mail.push(
        serde_json::from_value(serde_json::json!({
            "id": 125,
            "from": 2,
            "to": 1,
            "task": 121,
            "reply_to": 123,
            "text": format!(
                concat!(
                    "## 检查结果\n\n- 保留 `src/main.rs`\n- 下一步\n\n",
                    "```rust\nlet value = 42;\n```\n{}\nMAIL_END"
                ),
                "正文".repeat(200)
            )
        }))
        .unwrap(),
    );
    Ui::new(snapshot)
}

fn rendered(ui: &Ui) -> String {
    build(ui, 1)
        .iter()
        .flat_map(|block| crate::render::blocks::layout_block(block, 100))
        .map(|line| line.to_string())
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn empty_mail_has_a_short_message() {
    let mut ui = fixture();
    ui.snapshot.mail.clear();
    assert!(rendered(&ui).contains(&ui.translation.label("mail-empty")));
    assert!(sources(&ui, 1).is_empty());
}

#[tokio::test]
async fn mail_preview_and_expansion_preserve_markdown_and_identity() {
    let mut ui = fixture();
    let _prepared = crate::render::markdown::prepare(sources(&ui, 1))
        .await
        .unwrap();
    let collapsed = rendered(&ui);
    assert!(
        !super::super::conversation::build(&ui, 1)
            .iter()
            .flat_map(|block| block.source_lines())
            .any(|line| line.to_string().contains("来自 Reviewer"))
    );
    assert!(collapsed.contains("来自 Reviewer"));
    assert!(collapsed.contains("任务 #121"));
    assert!(collapsed.contains("回复 #123"));
    assert!(collapsed.contains("展开全文"));
    assert!(!collapsed.contains("MAIL_END"));
    assert!(!collapsed.contains("## 检查结果"));
    assert!(build(&ui, 1)[1].card.is_some());
    toggle(&mut ui, &serde_json::json!({"mail": 125})).unwrap();
    let _expanded = crate::render::markdown::prepare(sources(&ui, 1))
        .await
        .unwrap();
    let text = rendered(&ui);
    assert!(text.contains("MAIL_END"));
    assert!(text.contains("let value = 42;"));
    assert!(text.contains("收起"));
    assert_eq!(ui.snapshot.mail[0].text.matches("MAIL_END").count(), 1);
    toggle(&mut ui, &serde_json::Value::Null).unwrap();
    assert!(!rendered(&ui).contains("MAIL_END"));
}

#[test]
fn delivery_and_waiting_use_runtime_facts_and_keep_replies_in_one_card() {
    let mut ui = fixture();
    ui.snapshot.mail[0].delivery = MailDelivery::Queued { execution: 200 };
    ui.snapshot
        .scheduling
        .insert(200, SchedulingWait::Workspace { agent: 2 });
    let mut reply = ui.snapshot.mail[0].clone();
    reply.id = 126;
    reply.from = 1;
    reply.to = 2;
    reply.reply_to = Some(125);
    reply.text = "收到，我来检查".into();
    reply.delivery = MailDelivery::Delivered {
        run: 300,
        request_index: Some(0),
    };
    ui.snapshot.mail.push(reply);
    assert_eq!(threads(&ui, 1).len(), 1);
    assert_eq!(
        build(&ui, 1)
            .iter()
            .filter(|block| block.card.is_some())
            .count(),
        1
    );
    let text = rendered(&ui);
    assert!(text.contains("已排队 · 轮次 #200"));
    assert!(text.contains("等待 · agent #2 正在使用工作区"));
    assert!(text.contains("发给 Reviewer"));
    assert!(text.contains("回复 #125"));
    assert!(text.contains("收到，我来检查"));
    assert!(text.contains("已交付模型 · Run #300 · 请求 #1"));
    ui.snapshot.mail[0].delivery = MailDelivery::Historical;
    assert!(!rendered(&ui).contains("正在使用工作区"));
}

#[test]
fn outgoing_mail_shows_delivery_before_a_reply_exists() {
    let mut ui = fixture();
    ui.snapshot.mail[0].from = 1;
    ui.snapshot.mail[0].to = 2;
    ui.snapshot.mail[0].reply_to = None;
    ui.snapshot.mail[0].delivery = MailDelivery::Queued { execution: 200 };
    ui.snapshot.scheduling.insert(200, SchedulingWait::Disabled);
    let text = rendered(&ui);
    assert!(text.contains("发给 Reviewer"));
    assert!(text.contains("已排队 · 轮次 #200"));
    assert!(text.contains("接收Agent已停用"));
    toggle(&mut ui, &serde_json::json!({"mail": 125})).unwrap();
    assert!(mail_buffer(&ui, 1).unwrap().expanded_mail.contains(&125));
}

#[test]
fn destroyed_recipient_keeps_name_and_terminal_delivery_status() {
    let mut ui = fixture();
    ui.snapshot.mail[0].from = 1;
    ui.snapshot.mail[0].to = 2;
    ui.snapshot.mail[0].delivery = MailDelivery::RecipientDestroyed;
    let retired = ui.snapshot.agents.remove(&2).unwrap();
    ui.snapshot.retired_agents.insert(2, retired);
    let text = rendered(&ui);
    assert!(text.contains("发给 Reviewer"));
    assert!(text.contains("尚未交付 · 接收方已销毁"));
    assert!(mail_wait(&ui, &ui.snapshot.mail[0]).is_none());
}

#[test]
fn bounded_thread_pages_and_explicit_old_id_remain_keyboard_accessible() {
    let mut ui = fixture();
    for id in 200..210 {
        let mut mail = ui.snapshot.mail[0].clone();
        mail.id = id;
        mail.reply_to = None;
        mail.text = format!("MAIL_{id}");
        ui.snapshot.mail.push(mail);
    }
    assert_eq!(visible_threads(&ui, 1).0.len(), THREADS_PER_PAGE);
    assert!(!rendered(&ui).contains("消息 #125"));
    page(&mut ui, true).unwrap();
    assert_eq!(visible_threads(&ui, 1).1, 1);
    toggle(&mut ui, &serde_json::json!({"mail": 125})).unwrap();
    assert!(rendered(&ui).contains("MAIL_END"));
    assert_eq!(visible_threads(&ui, 1).1, 2);
    page(&mut ui, false).unwrap();
    assert_eq!(visible_threads(&ui, 1).1, 1);
}

#[test]
fn global_keymap_toggles_only_the_receiving_conversation() {
    let mut ui = fixture();
    ui.configure_keymap(
        serde_json::from_value(serde_json::json!({
            "global": [{
                "keys": ["F6"],
                "action": "ui.mail.toggle",
                "args": {"mail": 125}
            }]
        }))
        .unwrap(),
    )
    .unwrap();
    let window = ui.desktop.focused();
    let tab = ui.desktop.active_tab();
    let key = crate::keymap::parse_key("F6").unwrap();
    crate::key_action(&mut ui, key).unwrap();
    assert!(expanded(&ui, &ui.snapshot.mail[0]));
    let main = ui.default_view_window.unwrap();
    assert_eq!(
        ui.desktop.window(main).unwrap().buffer,
        ui.agent_buffers[&1].mail
    );
    assert_eq!(ui.desktop.focused(), window);
    assert_eq!(ui.desktop.active_tab(), tab);
    crate::key_action(&mut ui, key).unwrap();
    assert!(!expanded(&ui, &ui.snapshot.mail[0]));
    assert!(toggle(&mut ui, &serde_json::json!({"mail": 999})).is_err());
    assert!(
        crate::actions::validate(
            "ui.mail.toggle",
            &serde_json::json!({"mail": "125"})
        )
        .is_err()
    );
    assert!(
        crate::actions::validate(
            "ui.mail.toggle",
            &serde_json::json!({"mail": 125, "other": true})
        )
        .is_err()
    );
}

proptest::proptest! {
    #[test]
    fn preview_is_a_bounded_utf8_prefix(text in ".{0,2000}") {
        let short = preview(&text);
        proptest::prop_assert!(text.starts_with(short));
        proptest::prop_assert!(short.chars().count() <= PREVIEW_CHARS);
        proptest::prop_assert!(short.lines().count() <= PREVIEW_LINES);
    }
}
