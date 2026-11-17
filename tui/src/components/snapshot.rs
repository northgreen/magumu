//! 可跨语言读取的布局与内容元数据，不包含Ratatui对象或可变状态引用
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DesktopSnapshot {
    pub commands: Vec<crate::SlashCommand>,
    pub message: String,
    pub buffers: Vec<BufferSnapshot>,
    pub windows: Vec<WindowSnapshot>,
    pub tabs: Vec<TabSnapshot>,
    pub focused: Option<u64>,
}
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BufferSnapshot {
    pub offline: bool,
    pub id: u64,
    pub title: String,
    pub revision: u64,
    pub text: String,
    pub items: usize,
}
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WindowSnapshot {
    pub id: u64,
    pub buffer: u64,
    pub tab: u64,
    pub floating: bool,
    pub cursor: usize,
    pub scroll: u16,
    pub horizontal: u16,
    pub selection: usize,
    pub follow: bool,
}
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TabSnapshot {
    pub id: u64,
    pub name: String,
}
pub(super) fn capture(ui: &crate::Ui) -> DesktopSnapshot {
    DesktopSnapshot {
        commands: ui.commands.clone(),
        message: ui.message.clone(),
        buffers: ui
            .desktop
            .buffers()
            .map(|buffer| BufferSnapshot {
                offline: buffer.content.offline,
                id: buffer.id.0,
                title: buffer.title.clone(),
                revision: buffer.revision,
                text: buffer
                    .content
                    .pane
                    .as_ref()
                    .map(|pane| pane.editor.text.clone())
                    .unwrap_or_else(|| {
                        buffer
                            .content
                            .lines
                            .iter()
                            .map(ToString::to_string)
                            .collect::<Vec<_>>()
                            .join("\n")
                    }),
                items: buffer.content.items.len(),
            })
            .collect(),
        windows: ui
            .desktop
            .windows()
            .map(|window| WindowSnapshot {
                id: window.id.0,
                buffer: window.buffer.0,
                tab: window.tab.0,
                floating: matches!(window.mode, crate::framework::WindowMode::Floating(_)),
                cursor: window.viewport.cursor,
                scroll: window.viewport.scroll,
                horizontal: window.viewport.horizontal,
                selection: window.viewport.selection,
                follow: window.viewport.follow,
            })
            .collect(),
        tabs: ui
            .desktop
            .tabs()
            .map(|tab| TabSnapshot {
                id: tab.id.0,
                name: tab.name.clone(),
            })
            .collect(),
        focused: ui.desktop.focused().map(|id| id.0),
    }
}
