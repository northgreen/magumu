//! Buffer/Window管理页；选择项保存真实身份，关闭视图仅释放Window
use super::*;
use crate::render::content::{ContentItem, Projection};
use crate::scene::text::Style;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Target {
    Buffer(BufferId),
    Window {
        id: WindowId,
        buffer: BufferId,
        tab: Option<TabId>,
    },
}

fn item(text: String, target: Target) -> ContentItem {
    let mut item = ContentItem::new(text).style(Style::group("ui.text"));
    item.target = Some(target);
    item
}

pub(crate) fn project(ui: &Ui, query: &str) -> Projection {
    let mut items = vec![];
    for tab in ui.desktop.tabs() {
        for window in ui
            .desktop
            .windows()
            .filter(|w| tab.members.contains_key(&w.id))
        {
            let Some(buffer) = ui.desktop.buffer(window.buffer) else {
                continue;
            };
            if buffer.content.kind == BufferKind::Buffers {
                continue;
            }
            let current = if Some(tab.id) == ui.desktop.active_tab() {
                "当前Tab"
            } else {
                "后台Tab"
            };
            let focused = if Some(window.id) == ui.desktop.focused() {
                " · 焦点"
            } else {
                ""
            };
            items.push(item(
                format!(
                    concat!(
                        "窗口 / {} · {}{} · {}\n",
                        "{} · agent {} · W{} B{}"
                    ),
                    tab.name,
                    current,
                    focused,
                    buffer.title,
                    kind_label(buffer.content.kind),
                    agent_label(buffer.content.agent),
                    window.id.0,
                    buffer.id.0
                ),
                Target::Window {
                    id: window.id,
                    buffer: buffer.id,
                    tab: Some(tab.id),
                },
            ));
        }
    }
    for window in ui
        .desktop
        .windows()
        .filter(|w| ui.desktop.membership_count(w.id) == 0)
    {
        let Some(buffer) = ui.desktop.buffer(window.buffer) else {
            continue;
        };
        items.push(item(
            format!(
                "窗口 / 未挂载 · {} · W{} B{} · {}个内容引用",
                buffer.title,
                window.id.0,
                buffer.id.0,
                window.buffer_tabs.as_ref().map_or(1, Vec::len)
            ),
            Target::Window {
                id: window.id,
                buffer: buffer.id,
                tab: None,
            },
        ));
    }
    for buffer in ui.desktop.buffers() {
        if buffer.content.kind == BufferKind::Buffers {
            continue;
        }
        let windows = ui
            .desktop
            .windows()
            .filter(|w| w.holds_buffer(buffer.id))
            .collect::<Vec<_>>();
        let visible = windows
            .iter()
            .any(|w| ui.desktop.active_member(w.id).is_some());
        let state = if buffer.content.offline {
            "离线 · 保留内容"
        } else if visible {
            "可见"
        } else {
            "隐藏"
        };
        items.push(item(
            format!(
                "内容 / {} · {} · {state}\nagent {} · {}个视图 · B{}",
                kind_label(buffer.content.kind),
                buffer.title,
                agent_label(buffer.content.agent),
                windows.len(),
                buffer.id.0
            ),
            Target::Buffer(buffer.id),
        ));
    }
    let query = query.to_lowercase();
    items.retain(|item| item.text.to_lowercase().contains(&query));
    Projection {
        blocks: vec![],
        lines: vec![],
        items,
        pages: vec![],
    }
}

fn kind_label(kind: BufferKind) -> &'static str {
    match kind {
        BufferKind::Header => "概览栏",
        BufferKind::Status => "状态栏",
        BufferKind::Agents => "Agents",
        BufferKind::Conversation => "对话",
        BufferKind::Mail => "邮件",
        BufferKind::Editor => "输入框",
        BufferKind::Tasks => "Tasks",
        BufferKind::Inbox => "Inbox",
        BufferKind::Runtime => "Runtime",
        BufferKind::Tools => "工具详情",
        BufferKind::Diff => "差异",
        BufferKind::Summary => "上下文摘要",
        BufferKind::Prompt => "提示词预览",
        BufferKind::Palette => "命令面板",
        BufferKind::Candidates => "命令候选",
        BufferKind::Buffers => "Buffers",
        BufferKind::Extension => "扩展视图",
        BufferKind::Terminal => "终端",
    }
}

fn agent_label(agent: Option<magumu_session_api::Id>) -> String {
    agent.map_or_else(|| "无".into(), |id| format!("#{id}"))
}

/// 发布新清单时按目标重定位，已消失目标保留失效行，避免刷新后误关相邻项。
pub(crate) fn preserve_selection(
    ui: &mut Ui,
    buffer: BufferId,
    items: &mut Vec<ContentItem>,
) {
    let Some(old) = ui.desktop.buffer(buffer) else {
        return;
    };
    if old.content.kind != BufferKind::Buffers {
        return;
    }
    let selected = ui
        .desktop
        .windows()
        .filter(|w| w.buffer == buffer)
        .filter_map(|w| {
            old.content
                .items
                .get(w.viewport.selection)
                .map(|item| (w.id, item.clone()))
        })
        .collect::<Vec<_>>();
    for (window, previous) in selected {
        let index = items
            .iter()
            .position(|item| item.target == previous.target)
            .unwrap_or_else(|| {
                let mut stale = previous;
                if !stale.text.starts_with("[已失效]") {
                    stale.text = format!("[已失效] {}", stale.text);
                }
                stale.style = Style::group("diagnostic.warning");
                items.push(stale);
                items.len() - 1
            });
        if let Ok(view) = ui.desktop.viewport_mut(window) {
            view.selection = index;
        }
    }
}

pub(crate) fn action(
    ui: &mut Ui,
    action: &str,
    args: &serde_json::Value,
) -> Result<()> {
    let window = ui
        .desktop
        .focused()
        .ok_or_else(|| Error::InvalidTransition("没有Buffer管理窗口".into()))?;
    let view = ui.desktop.window(window).unwrap();
    let buffer = view.buffer;
    let selected = ui
        .desktop
        .buffer(buffer)
        .unwrap()
        .content
        .items
        .get(view.viewport.selection)
        .and_then(|item| item.target);
    if matches!(action, "buffers.insert" | "buffers.backspace") {
        let content = &mut ui.desktop.buffer_mut(buffer).unwrap().content;
        if action == "buffers.insert" {
            content.query.push_str(
                args.get("text").and_then(|v| v.as_str()).unwrap_or(""),
            );
        } else {
            content.query.pop();
        }
        // 搜索是明确的选择重置；刷新本身则按目标保持。
        content.items.clear();
        ui.desktop.viewport_mut(window).unwrap().selection = 0;
        ui.content_generation = ui.content_generation.wrapping_add(1);
        return Ok(());
    }
    let target = selected
        .ok_or_else(|| Error::InvalidTransition("没有选中项".into()))?;
    match target {
        Target::Window { id, buffer, tab } => {
            if ui.desktop.window(id).is_none_or(|w| w.buffer != buffer)
                || tab.is_some_and(|tab| ui.desktop.member(tab, id).is_none())
            {
                return Err(Error::InvalidTransition(
                    "目标窗口已关闭或重绑，请重新选择".into(),
                ));
            }
            if action == "buffers.close" {
                return ui.close_window(id);
            }
            ui.close_window(window)?;
            if let Some(tab) = tab {
                ui.desktop.select_tab(tab).map_err(framework_error)?;
            } else {
                let tab = ui.desktop.active_tab().ok_or_else(|| {
                    framework_error(FrameworkError::UnknownTab)
                })?;
                ui.desktop
                    .attach_tab_window(tab, id)
                    .map_err(framework_error)?;
                tracing::info!(
                    event = "tui_window_attached",
                    tab = tab.0,
                    window = id.0,
                    buffer = buffer.0,
                    "重新挂载窗口"
                );
            }
            ui.focus_window(id)?;
        }
        Target::Buffer(id) => {
            if action == "buffers.close" {
                return Err(Error::InvalidTransition(
                    "内容不会被关闭操作删除；请选择窗口行".into(),
                ));
            }
            if ui.desktop.buffer(id).is_none() {
                return Err(Error::InvalidTransition("目标内容已移除".into()));
            }
            ui.close_window(window)?;
            let parent = ui.desktop.focused().ok_or_else(|| {
                Error::InvalidTransition("没有可以展示内容的窗口".into())
            })?;
            ui.bind_window(parent, id)?;
            ui.focus_window(parent)?;
        }
    }
    Ok(())
}
