//! 角色范围、声明存在状态及跨角色目录身份的回归。
use super::*;
use crate::tool_inspection::{State, action, publish};
use crate::{
    Ui,
    framework::{BufferId, WindowId},
};
use magumu_session_api::role_inspection::{
    RoleDeclarationField, RoleFieldChange, RoleFieldSource, RoleInspectionMode,
};
use proptest::prelude::*;
use serde_json::json;
use tokio_util::sync::CancellationToken;

fn role(name: &str, mode: &str) -> InspectedRole {
    InspectedRole {
        name: name.into(),
        parent: (name != "Object").then(|| "Object".into()),
        lineage: if name == "Object" {
            vec![name.into()]
        } else {
            vec!["Object".into(), name.into()]
        },
        builtin: name == "Object",
        mode: mode.into(),
        declaration: vec![
            RoleDeclarationField {
                field: "execute".into(),
                value: None,
            },
            RoleDeclarationField {
                field: "write".into(),
                value: Some(Data::Bool(false)),
            },
            RoleDeclarationField {
                field: "permissions".into(),
                value: Some(Data::List(vec![])),
            },
        ],
        effective: serde_json::from_value(json!({
            "name": name, "system_prompt": format!("{name} prompt"),
            "tools": ["fs.read"], "capabilities": ["user.inspect"],
            "disabled_tools": ["fs.patch"],
        }))
        .unwrap(),
        sources: vec![RoleFieldSource {
            field: "permissions".into(),
            item: Some("rule-2026".into()),
            role: "Object".into(),
            kind: "builtin".into(),
        }],
        changes: vec![RoleFieldChange {
            field: "tools".into(),
            item: Some("fs.patch".into()),
            role: name.into(),
            operation: "disable".into(),
        }],
    }
}
fn directory() -> Catalog {
    Catalog {
        agent: 7,
        revision: 10,
        title: "TOOLS".into(),
        root_len: 2,
        rows: vec![
            Row {
                key: Key::Member(Member::Capability("user.inspect".into())),
                label: "组 user.inspect · selected=false".into(),
                detail: "组原始声明".into(),
                members: Some(vec![Key::Member(Member::Tool(
                    "fs.read".into(),
                ))]),
            },
            Row {
                key: Key::Member(Member::Tool("fs.read".into())),
                label: "工具 fs.read · enabled=false".into(),
                detail: "input schema\noutput schema\nenabled=false".into(),
                members: None,
            },
        ],
    }
}
fn report(all: bool) -> RoleInspection {
    RoleInspection {
        agent: 7,
        session: 8,
        revision: 10,
        current_role: "Child".into(),
        mode: if all {
            RoleInspectionMode::All
        } else {
            RoleInspectionMode::Current
        },
        roots: if all {
            vec!["Object".into(), "Child".into()]
        } else {
            vec!["Child".into()]
        },
        roles: vec![role("Object", "builtin"), role("Child", "merge")],
    }
}
fn fixture(all: bool) -> (Ui, BufferId, WindowId) {
    let mut ui = Ui::new(Default::default());
    ui.help_lines(252, "INSPECT ROLES", vec![]).unwrap();
    let window = ui.desktop.focused().unwrap();
    let buffer = ui.desktop.window(window).unwrap().buffer;
    let mut loading = State::loading(CancellationToken::new());
    loading.heading = "INSPECT ROLES".into();
    ui.desktop.buffer_mut(buffer).unwrap().content.inspection = Some(loading);
    publish(&mut ui, buffer, project(report(all), directory()).unwrap());
    (ui, buffer, window)
}
fn invoke(ui: &mut Ui, action_id: &str, text: &str) {
    assert!(action(ui, action_id, &json!({"text": text})).unwrap());
}

fn page_text(ui: &Ui, buffer: BufferId) -> String {
    let content = &ui.desktop.buffer(buffer).unwrap().content;
    if content.items.is_empty() {
        return content.text();
    }
    content
        .items
        .iter()
        .map(|item| item.text.as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

proptest! {
    #[test]
    fn root_scope_and_parent_navigation_are_exact(all in any::<bool>()) {
        let (mut ui, buffer, window) = fixture(all);
        let content = &ui.desktop.buffer(buffer).unwrap().content;
        prop_assert_eq!(content.items.len(), if all { 2 } else { 1 });
        prop_assert!(content.items.iter().any(|row| row.text.contains("当前")));
        if all {
            prop_assert!(content.items[0].text.contains("内置根"));
            ui.desktop.viewport_mut(window).unwrap().selection = 1;
        }
        invoke(&mut ui, "buffers.open", "");
        let content = &ui.desktop.buffer(buffer).unwrap().content;
        prop_assert!(content.items[0].text.contains("目标角色 Child"));
        ui.desktop.viewport_mut(window).unwrap().selection = 1;
        invoke(&mut ui, "buffers.open", "");
        let text = page_text(&ui, buffer);
        prop_assert!(text.contains("目标角色 Object"));
        prop_assert!(text.contains("parent=无（内置根）"));
        invoke(&mut ui, "ui.escape", "");
        prop_assert_eq!(ui.desktop.window(window).unwrap().viewport.selection, 1);
        invoke(&mut ui, "ui.escape", "");
        prop_assert_eq!(ui.desktop.buffer(buffer).unwrap().content.items.len(),
            if all { 2 } else { 1 });
    }
}

#[test]
fn role_group_tool_navigation_keeps_target_and_directory_status_separate() {
    let (mut ui, buffer, window) = fixture(false);
    invoke(&mut ui, "buffers.open", "");
    invoke(&mut ui, "buffers.insert", "user.inspect");
    ui.desktop.viewport_mut(window).unwrap().selection = 1;
    invoke(&mut ui, "buffers.open", "");
    let text = page_text(&ui, buffer);
    assert!(text.contains("目标角色 Child"));
    assert!(text.contains("组原始声明"));
    ui.desktop.viewport_mut(window).unwrap().selection = 1;
    invoke(&mut ui, "buffers.open", "");
    let text = page_text(&ui, buffer);
    assert!(text.contains("目标角色 Child · 工具目录 Agent 7 · all"));
    assert!(text.contains("目录中的 enabled/selected/权限仅描述该 Agent"));
    assert!(text.contains("input schema"));
    assert!(text.contains("enabled=false"));
    invoke(&mut ui, "ui.escape", "");
    invoke(&mut ui, "ui.escape", "");
    assert!(
        ui.desktop
            .window(window)
            .unwrap()
            .title
            .as_ref()
            .is_some_and(|title| title.contains("user.inspect"))
    );
}

#[test]
fn declarations_keep_omission_false_empty_and_replace_blank() {
    let mut inspected = role("Replace", "replace");
    inspected.changes.push(RoleFieldChange {
        field: "permissions".into(),
        item: None,
        role: "Replace".into(),
        operation: "clear".into(),
    });
    let text = detail(&inspected).unwrap();
    for expected in [
        "execute = 缺省（未填写）",
        "write = 显式 false",
        "permissions = 显式 []",
        "blank 空白默认值",
        "permissions[rule-2026] ← Object",
        "停用 (disable)",
        "清空 (clear)",
        "Replace prompt",
        "三、最终生效值",
    ] {
        assert!(text.contains(expected), "{expected}: {text}");
    }
}

#[test]
fn missing_specs_remain_literal_and_missing_roots_fail() {
    let catalog = project(report(false), directory()).unwrap();
    let missing = catalog
        .rows
        .iter()
        .find(|row| {
            row.key
                == Key::RoleMember(
                    "Child".into(),
                    Member::Tool("fs.patch".into()),
                )
        })
        .unwrap();
    assert!(missing.detail.contains("当前已注册目录没有该成员"));
    let mut invalid = report(false);
    invalid.roots.push("missing".into());
    assert!(matches!(
        project(invalid, directory()),
        Err(Error::Protocol(_))
    ));
}

#[test]
fn declaration_data_lists_link_tools_and_groups_without_effective_members() {
    let mut report = report(false);
    let child = &mut report.roles[1];
    child.effective.tools.clear();
    child.effective.capabilities.clear();
    child.effective.disabled_tools.clear();
    child.declaration.extend([
        RoleDeclarationField {
            field: "tools".into(),
            value: Some(Data::List(vec![Data::String("fs.read".into())])),
        },
        RoleDeclarationField {
            field: "capabilities".into(),
            value: Some(Data::List(vec![Data::String("user.inspect".into())])),
        },
    ]);
    assert_eq!(
        role_members(child),
        vec![
            Member::Tool("fs.read".into()),
            Member::Capability("user.inspect".into()),
        ]
    );
    let (mut ui, buffer, window) = fixture(false);
    publish(&mut ui, buffer, project(report, directory()).unwrap());
    invoke(&mut ui, "buffers.open", "");
    invoke(&mut ui, "buffers.insert", "user.inspect");
    ui.desktop.viewport_mut(window).unwrap().selection = 1;
    invoke(&mut ui, "buffers.open", "");
    assert!(page_text(&ui, buffer).contains("组原始声明"));
    ui.desktop.viewport_mut(window).unwrap().selection = 1;
    invoke(&mut ui, "buffers.open", "");
    let text = page_text(&ui, buffer);
    assert!(text.contains("input schema"));
    assert!(text.contains("目标角色 Child"));
}

#[test]
fn declaration_data_that_cannot_render_as_json_returns_protocol_error() {
    let mut inspected = role("Child", "merge");
    inspected.declaration[1].value = Some(Data::Bytes(vec![1]));
    assert!(matches!(detail(&inspected), Err(Error::Protocol(message))
        if message.contains("角色声明字段 write")));
}
