//! 搜索、分层身份、详情返回和关闭取消的属性回归。
use super::*;
use proptest::prelude::*;

fn fixture() -> (Ui, BufferId, WindowId) {
    let mut ui = Ui::new(Default::default());
    ui.help_lines(253, "INSPECT TOOLS", vec![]).unwrap();
    let window = ui.desktop.focused().unwrap();
    let buffer = ui.desktop.window(window).unwrap().buffer;
    ui.desktop.buffer_mut(buffer).unwrap().content.inspection =
        Some(State::loading(CancellationToken::new()));
    let rows = vec![
        Row {
            key: Key::Member(Member::Capability("user.test".into())),
            label: "组 user.test · selected=true live=true".into(),
            detail: "组说明 · approved=true pending=false revision=7".into(),
            members: Some(vec![Key::Member(Member::Tool("fs.read".into()))]),
        },
        Row {
            key: Key::Member(Member::Tool("fs.read".into())),
            label: "工具 fs.read · enabled=true".into(),
            detail: concat!(
                "input schema\n{\"type\":\"object\"}\n",
                "output schema\n{}\n参数授权：尚未求值"
            )
            .into(),
            members: None,
        },
        Row {
            key: Key::Member(Member::Tool("standalone".into())),
            label: "工具 standalone · enabled=false".into(),
            detail: "独立工具说明".into(),
            members: None,
        },
    ];
    publish(
        &mut ui,
        buffer,
        Catalog {
            agent: 1,
            revision: 7,
            title: "INSPECT TOOLS · all".into(),
            root_len: rows.len(),
            rows,
        },
    );
    (ui, buffer, window)
}
fn invoke(ui: &mut Ui, action: &str, text: &str) {
    assert!(
        super::action(ui, action, &serde_json::json!({"text":text})).unwrap()
    );
}

proptest! {
    #[test]
    fn search_preserves_exact_identity_and_escape_restores_query(
        upper in any::<bool>(), padding in 0usize..10,
    ) {
        let (mut ui, buffer, window) = fixture();
        let query = if upper { "FS.READ" } else { "fs.read" };
        invoke(&mut ui, "buffers.insert", query);
        let content = &ui.desktop.buffer(buffer).unwrap().content;
        prop_assert_eq!(content.items.len(), 1);
        invoke(&mut ui, "buffers.open", "");
        prop_assert!(ui.desktop.buffer(buffer).unwrap().content.text()
            .contains("input schema"));
        ui.desktop.viewport_mut(window).unwrap().scroll = padding as u16;
        invoke(&mut ui, "ui.escape", "");
        let content = &ui.desktop.buffer(buffer).unwrap().content;
        prop_assert_eq!(content.inspection.as_ref().unwrap().page.query.as_str(),
            query);
        prop_assert_eq!(content.items.len(), 1);
        prop_assert_eq!(ui.desktop.window(window).unwrap().viewport.scroll, 0);
    }

    #[test]
    fn unmatched_queries_reset_selection_and_remain_editable(
        suffix in "[a-z]{1,20}",
    ) {
        let (mut ui, buffer, window) = fixture();
        ui.desktop.viewport_mut(window).unwrap().selection = 2;
        invoke(&mut ui, "buffers.insert", &format!("absent_{suffix}"));
        prop_assert!(ui.desktop.buffer(buffer).unwrap().content.items.is_empty());
        prop_assert_eq!(ui.desktop.window(window).unwrap().viewport.selection, 0);
        invoke(&mut ui, "buffers.backspace", "");
        prop_assert!(super::focused(&ui));
    }
}

#[test]
fn group_members_drill_down_and_escape_returns_to_the_parent() {
    let (mut ui, buffer, window) = fixture();
    invoke(&mut ui, "buffers.open", "");
    let content = &ui.desktop.buffer(buffer).unwrap().content;
    assert_eq!(content.items.len(), 2);
    assert!(content.items[0].text.contains("approved=true"));
    assert!(content.items[1].text.contains("fs.read"));
    ui.desktop.viewport_mut(window).unwrap().selection = 1;
    invoke(&mut ui, "buffers.open", "");
    assert!(
        ui.desktop
            .buffer(buffer)
            .unwrap()
            .content
            .text()
            .contains("参数授权：尚未求值")
    );
    invoke(&mut ui, "ui.escape", "");
    assert_eq!(ui.desktop.window(window).unwrap().viewport.selection, 1);
    invoke(&mut ui, "ui.escape", "");
    assert_eq!(ui.desktop.buffer(buffer).unwrap().content.items.len(), 3);
    assert!(
        !super::action(&mut ui, "ui.escape", &serde_json::json!({})).unwrap()
    );
}

#[test]
fn closing_cancels_loading_and_control_characters_are_literal() {
    let (mut ui, buffer, window) = fixture();
    let cancel = ui
        .desktop
        .buffer(buffer)
        .unwrap()
        .content
        .inspection
        .as_ref()
        .unwrap()
        .cancel
        .clone();
    ui.close_window(window).unwrap();
    assert!(cancel.is_cancelled());
    assert_eq!(safe("name\u{1b}[2J\0"), "name\\u{1b}[2J\\u{0}");
}
