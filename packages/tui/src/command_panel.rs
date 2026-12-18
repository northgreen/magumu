//! 独立Action面板；查询和参数与agent输入草稿分别持有。
use crate::{BufferKind, Ui, components::action_registry::Descriptor};
use magumu_session_api::{Error, Result};

pub(crate) fn action_name(id: &str) -> String {
    match id {
        "ui.quit" => "退出应用",
        "ui.terminal.open" => "打开交互终端",
        "ui.terminal.close" => "结束终端及内部进程",
        "ui.terminal.enter" => "捕获终端输入",
        "ui.terminal.escape" => "释放终端输入",
        "ui.mouse.toggle" => "切换鼠标捕获",
        "ui.command.panel" | "ui.detail.palette" => "打开命令面板",
        "ui.window.vsplit" => "左右分屏",
        "ui.window.split" => "上下分屏",
        "ui.window.next" => "切换窗口",
        "ui.window.close" => "全局关闭窗口",
        "ui.window.detach" => "从当前布局移除窗口",
        "ui.tab.close" => "关闭布局页并保留窗口",
        "ui.buffer.close" => "释放当前窗口内容引用",
        "ui.window.float" => "切换浮动窗口",
        "ui.tab.new" => "新建工作区页",
        "ui.tab.next" => "下一个工作区页",
        "ui.tab.previous" => "上一个工作区页",
        "ui.buffer.next" => "下一个内容页签",
        "ui.buffer.previous" => "上一个内容页签",
        "ui.buffer.select" => "按index参数选择内容页签（从1开始）",
        "ui.view.agents" => "查看会话历史",
        "ui.view.tasks" => "查看任务",
        "ui.view.inbox" => "查看消息收件箱",
        "ui.view.runtime" => "查看组件运行时",
        "ui.focus_editor" => "聚焦输入草稿",
        "ui.which_key.toggle" => "切换快捷键提示",
        "ui.cancel" => "取消当前操作",
        "ui.escape" => "关闭当前浮层或模式",
        "ui.agent.previous" => "切换到上一个 agent",
        "ui.agent.next" => "切换到下一个 agent",
        "ui.detail.tools" | "ui.tool.details" => "查看工具调用详情",
        "ui.mail.toggle" => "展开或收起邮件",
        "ui.mail.open" => "查看 Agent 邮件",
        "ui.mail.previous" => "较早邮件",
        "ui.mail.next" => "较新邮件",
        "ui.detail.diff" => "查看文件差异",
        "ui.detail.summary" => "查看上下文摘要",
        "ui.detail.prompt" => "查看实际请求提示词",
        "ui.detail.modal_inbox" => "打开授权与提问收件箱",
        "ui.scroll" => "滚动当前窗口",
        "ui.scroll.page_up" => "向上翻页",
        "ui.scroll.page_down" => "向下翻页",
        "ui.scroll.top" => "跳到当前视图开头",
        "ui.scroll.bottom" => "跳到当前视图末尾",
        "ui.select.up" => "选择上一项",
        "ui.select.down" => "选择下一项",
        "ui.command.start" => "输入斜杠命令",
        "keymap.insert" => "筛选快捷键",
        "keymap.backspace" => "删除快捷键筛选字符",
        "keymap.details" => "查看快捷键详情",
        "keymap.back" => "返回快捷键列表",
        "output.visual" => "进入文本选择模式",
        "output.lines" => "进入整行选择模式",
        "output.left" => "选择位置左移",
        "output.right" => "选择位置右移",
        "output.up" => "选择位置上移",
        "output.down" => "选择位置下移",
        "output.home" => "移动到选择行首",
        "output.end" => "移动到选择行尾",
        "output.copy" => "复制选中的输出",
        "output.source" => "切换输出源码展示",
        "output.clear" => "结束输出选择",
        "agent.task.accept" => "验收任务结果",
        "agent.task.create" => "创建未分配任务",
        "agent.task.assign" => "分配所选任务",
        "agent.task.start" => "开始所选任务",
        "agent.task.dependencies" => "修改所选任务依赖",
        "agent.task.split" => "拆分所选任务",
        "agent.task.rework" => "将所选任务退回返工",
        "agent.task.details" => "查看任务成果与影子参考",
        "agent.task.pause" => "暂停任务",
        "agent.task.resume" => "恢复任务",
        "agent.task.cancel" => "取消任务",
        "agent.approval.allow" => "允许授权请求",
        "agent.approval.deny" => "拒绝授权请求",
        "candidate.up" => "选择上一个补全候选",
        "candidate.down" => "选择下一个补全候选",
        "candidate.accept" => "填入补全候选",
        "candidate.submit" => "提交候选或当前输入",
        "candidate.dismiss" => "关闭补全候选",
        "edit.insert" => "输入文本",
        "edit.vim" => "执行 Vim 编辑动作",
        "edit.copy" => "复制草稿文本",
        "edit.paste" => "粘贴文本",
        "edit.submit" => "发送当前草稿",
        "edit.paste_image" => "粘贴图片附件",
        "edit.external" => "用外部编辑器修改草稿",
        "role.external" => "用外部编辑器修改角色提示词",
        "edit.remove_image" => "移除末张图片附件",
        "edit.newline" => "插入换行",
        "edit.backspace" => "删除前一个字符",
        "edit.delete" => "删除后一个字符",
        "edit.left" => "光标左移",
        "edit.right" => "光标右移",
        "edit.home" => "光标移至行首",
        "edit.end" => "光标移至行尾",
        "edit.up" => "光标上移",
        "edit.down" => "光标下移",
        "edit.history.previous" => "取回上一条输入历史",
        "edit.history.next" => "取回下一条输入历史",
        "edit.complete" => "补全当前输入",
        "palette.insert" => "筛选全局动作",
        "palette.backspace" => "删除动作筛选字符",
        "palette.up" => "选择上一个全局动作",
        "palette.down" => "选择下一个全局动作",
        "palette.submit" => "执行选中的全局动作",
        "palette.complete" => "补全动作与参数",
        "buffers.insert" => "筛选内容与窗口",
        "buffers.backspace" => "删除内容筛选字符",
        "buffers.open" => "打开内容或聚焦窗口",
        "buffers.close" => "关闭选中窗口",
        _ => return format!("执行动作：{id}"),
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

pub(crate) fn parameters_label(
    shape: &composition_compat::Shape,
) -> &'static str {
    use composition_compat::Shape;
    match shape {
        Shape::Null => "无参数",
        Shape::Bool => "布尔值",
        Shape::Integer { .. } => "整数",
        Shape::Float { .. } => "浮点数",
        Shape::String => "字符串",
        Shape::Bytes => "字节",
        Shape::List(_) => "列表",
        Shape::Map(_) => "映射",
        Shape::Tuple(_) => "元组",
        Shape::Record(_) => "JSON 对象",
        Shape::Variant(_) => "枚举变体",
        Shape::Ref(_) => "引用类型",
        Shape::Dynamic => "动态值",
        Shape::Callable => "回调",
        Shape::Object(_) => "对象",
    }
}

pub(crate) fn is_panel(ui: &Ui) -> bool {
    ui.focused_kind() == Some(BufferKind::Palette)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    #[test]
    fn every_builtin_action_has_a_specific_readable_name() {
        for action in crate::actions::descriptors() {
            assert!(!action.name.starts_with("执行动作："), "{}", action.id);
            assert_ne!(action.name, action.id);
        }
    }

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
    fn repeated_panel_shortcuts_keep_one_window_and_restore_focus() {
        let mut ui = Ui::new(Default::default());
        ui.focus_editor().unwrap();
        let original = ui.desktop.focused();
        let initial_count = ui.desktop.windows().count();
        let open = |ui: &mut Ui, key| {
            crate::key_action(ui, crate::keymap::parse_key(key).unwrap())
                .unwrap();
        };
        open(&mut ui, "Alt+x");
        let panel = ui.desktop.focused().unwrap();
        let buffer = ui.desktop.window(panel).unwrap().buffer;
        let query = "ui";
        ui.desktop.buffer_mut(buffer).unwrap().content.query = query.into();
        ui.desktop.viewport_mut(panel).unwrap().selection = 1;

        for key in ["Alt+x", "F9"].into_iter().cycle().take(300) {
            open(&mut ui, key);
        }

        assert_eq!(ui.desktop.windows().count(), initial_count + 1);
        assert_eq!(ui.desktop.focused(), Some(panel));
        assert_eq!(ui.desktop.buffer(buffer).unwrap().content.query, query);
        assert_eq!(ui.desktop.window(panel).unwrap().viewport.selection, 1);
        open(&mut ui, "Esc");
        assert_eq!(ui.desktop.windows().count(), initial_count);
        assert_eq!(ui.desktop.focused(), original);
    }

    #[test]
    fn panel_open_respects_another_modal() {
        let mut ui = Ui::new(Default::default());
        let modal = ui.open_detail(BufferKind::Inbox, true).unwrap();
        let count = ui.desktop.windows().count();

        assert!(ui.open_detail(BufferKind::Palette, true).is_err());
        assert_eq!(ui.desktop.focused(), Some(modal));
        assert_eq!(ui.desktop.windows().count(), count);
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
