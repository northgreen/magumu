//! 独立Action面板；查询和参数与agent输入草稿分别持有。
use crate::{BufferKind, Ui, components::action_registry::Descriptor};
use magumu_agent::{Error, Result};

pub(crate) fn action_name(id: &str) -> String {
    match id {
        "ui.quit" => "退出应用",
        "ui.mouse.toggle" => "切换鼠标捕获",
        "ui.command.panel" | "ui.detail.palette" => "打开命令面板",
        "ui.window.vsplit" => "左右分屏",
        "ui.window.split" => "上下分屏",
        "ui.window.next" => "切换窗口",
        "ui.window.close" => "关闭窗口",
        "ui.window.float" => "切换浮动窗口",
        "ui.tab.new" => "新建工作区页",
        "ui.tab.next" => "下一个工作区页",
        "ui.tab.previous" => "上一个工作区页",
        "ui.buffer.next" => "下一个内容页签",
        "ui.buffer.previous" => "上一个内容页签",
        "ui.view.agents" => "查看会话历史",
        "ui.view.tasks" => "查看任务",
        "ui.view.inbox" => "查看消息收件箱",
        "ui.view.runtime" => "查看组件运行时",
        "ui.focus_editor" => "聚焦输入草稿",
        "ui.which_key.toggle" => "切换快捷键提示",
        _ => return id.replace('.', " "),
    }
    .into()
}

fn fuzzy_match(text: &str, query: &str) -> bool {
    let text = text.to_lowercase();
    let mut remaining = text.chars();
    query
        .to_lowercase()
        .chars()
        .all(|wanted| remaining.by_ref().any(|character| character == wanted))
}

/// 展示与执行共用同一候选投影，参数以JSON对象输入。
pub(crate) fn candidates(ui: &Ui, query: &str) -> Vec<Descriptor> {
    let query = query.split_once(" :: ").map_or(query, |(name, _)| name);
    let mut actions = crate::actions::descriptors();
    actions.extend(
        ui.action_directory
            .entries
            .borrow()
            .values()
            .map(|entry| entry.descriptor.clone()),
    );
    actions.retain(|action| {
        action.scope == "global"
            && fuzzy_match(
                &format!(
                    "{} {} {}",
                    action.id, action.name, action.description
                ),
                query,
            )
    });
    actions.sort_by(|a, b| a.id.cmp(&b.id));
    actions
}

pub(crate) fn selected(ui: &mut Ui) -> Result<(String, serde_json::Value)> {
    let window = ui
        .desktop
        .focused()
        .ok_or_else(|| Error::InvalidTransition("没有命令面板".into()))?;
    let view = ui.desktop.window(window).unwrap();
    let query = &ui.desktop.buffer(view.buffer).unwrap().content.query;
    let actions = candidates(ui, query);
    let action = actions
        .get(view.viewport.selection)
        .ok_or_else(|| Error::InvalidArguments("没有匹配的全局动作".into()))?;
    let args = match query.split_once(" :: ") {
        Some((_, text)) if !text.trim().is_empty() => {
            serde_json::from_str(text).map_err(|error| {
                Error::InvalidArguments(format!("Action参数JSON：{error}"))
            })?
        }
        _ => serde_json::Value::Null,
    };
    let id = if action.version == 1 {
        action.id.clone()
    } else {
        format!("{}@{}", action.id, action.version)
    };
    ui.close_focused()?;
    Ok((id, args))
}

/// 通知适配入口；宿主的界面变更事件发布此消息。
pub(crate) fn notify_action_failure(ui: &mut Ui, error: &Error) {
    ui.notify_action_failure("command_panel", error);
}

pub(crate) fn action(
    ui: &mut Ui,
    action: &str,
    args: &serde_json::Value,
) -> Result<()> {
    let window = ui
        .desktop
        .focused()
        .ok_or_else(|| Error::InvalidTransition("没有命令面板".into()))?;
    let view = ui.desktop.window(window).unwrap();
    let buffer = view.buffer;
    let query = &ui.desktop.buffer(buffer).unwrap().content.query;
    let count = candidates(ui, query).len();
    match action {
        "palette.insert" => {
            ui.desktop
                .buffer_mut(buffer)
                .unwrap()
                .content
                .query
                .push_str(
                    args.get("text")
                        .and_then(|value| value.as_str())
                        .unwrap_or(""),
                );
            ui.desktop.viewport_mut(window).unwrap().selection = 0;
        }
        "palette.backspace" => {
            ui.desktop.buffer_mut(buffer).unwrap().content.query.pop();
            ui.desktop.viewport_mut(window).unwrap().selection = 0;
        }
        "palette.complete" => {
            let items = candidates(ui, query);
            if let Some(item) = items.get(view.viewport.selection) {
                let suffix =
                    if item.parameters == composition_compat::Shape::Null {
                        ""
                    } else {
                        " :: "
                    };
                ui.desktop.buffer_mut(buffer).unwrap().content.query =
                    format!("{}{suffix}", item.id);
                ui.desktop.viewport_mut(window).unwrap().selection = 0;
            }
        }
        "palette.up" | "palette.down" if count > 0 => {
            let view = ui.desktop.viewport_mut(window).unwrap();
            let delta = if action.ends_with("up") { -1 } else { 1 };
            view.selection = (view.selection as isize + delta)
                .rem_euclid(count as isize)
                as usize;
        }
        "palette.up" | "palette.down" => {}
        "palette.submit" => {
            let (id, args) = selected(ui)?;
            crate::actions::execute(ui, &id, &args)?;
        }
        _ => return Err(Error::Unknown(action.into())),
    }
    Ok(())
}

pub(crate) fn is_panel(ui: &Ui) -> bool {
    ui.focused_kind() == Some(BufferKind::Palette)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    proptest::proptest! {
        #![proptest_config(proptest::test_runner::Config::with_cases(8))]
        #[test]
        fn g4_window_command_panel_executes_without_agent_and_restores_draft(
            draft in "[a-z中]{1,20}",
        ) {
            let mut ui = Ui::new(Default::default());
            ui.focus_editor().unwrap();
            ui.pane().editor.text = draft.clone();
            let focus = ui.desktop.focused();
            crate::key_action(
                &mut ui, crate::keymap::parse_key("Alt+x").unwrap(),
            ).unwrap();
            action(&mut ui, "palette.insert", &serde_json::json!({
                "text": "ui.which_key.toggle",
            })).unwrap();
            let (id, args) = selected(&mut ui).unwrap();
            assert_eq!(id, "ui.which_key.toggle");
            crate::actions::execute(&mut ui, &id, &args).unwrap();
            assert_eq!(ui.desktop.focused(), focus);
            assert_eq!(ui.pane().editor.text, draft);
            assert!(ui.agent().is_none());
        }
    }

    #[test]
    fn g4_window_command_panel_escape_and_invalid_parameters() {
        let mut ui = Ui::new(Default::default());
        let original = ui.desktop.focused();
        crate::actions::execute(
            &mut ui,
            "ui.command.panel",
            &serde_json::Value::Null,
        )
        .unwrap();
        let panel = ui.desktop.focused().unwrap();
        assert!(!ui.desktop.window(panel).unwrap().options.border);
        let buffer = ui.desktop.window(panel).unwrap().buffer;
        ui.desktop.buffer_mut(buffer).unwrap().content.query =
            "ui.mouse.toggle :: {".into();
        assert!(matches!(selected(&mut ui), Err(Error::InvalidArguments(_))));
        assert_eq!(ui.desktop.focused(), Some(panel));
        crate::key_action(
            &mut ui,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        )
        .unwrap();
        assert!(ui.message.contains("动作失败"));
        crate::key_action(
            &mut ui,
            KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
        )
        .unwrap();
        assert_eq!(ui.desktop.focused(), original);
    }

    #[test]
    fn g4_window_command_panel_matches_chinese_and_displays_stable_id() {
        let ui = Ui::new(Default::default());
        let found = candidates(&ui, "关窗");
        assert!(found.iter().any(|action| action.id == "ui.window.close"));
        assert!(found.iter().all(|action| action.scope == "global"));
        let error = Error::InvalidArguments("参数无效".into());
        let mut ui = ui;
        notify_action_failure(&mut ui, &error);
        assert!(ui.message.contains(error.kind()));
    }
}
