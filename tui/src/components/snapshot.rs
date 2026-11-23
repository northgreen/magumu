//! 可跨语言读取的布局与内容元数据，不包含Ratatui对象或可变状态引用
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
#[derive(composition_compat::ComponentValue)]
#[component_value(name = "ui.desktop.snapshot", version = 2)]
/// 可信宿主读取的桌面快照；不携带框架或组件可变能力
pub struct DesktopSnapshot {
    /// 当前已发布命令目录
    pub commands: Vec<crate::SlashCommand>,
    /// 当前状态提示
    pub message: String,
    /// 全部共享内容的快照
    pub buffers: Vec<BufferSnapshot>,
    /// 全部窗口的独立视图状态
    pub windows: Vec<WindowSnapshot>,
    /// 全部布局页的身份和名称
    pub tabs: Vec<TabSnapshot>,
    /// 当前合法焦点Window身份
    pub focused: Option<u64>,
}
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
#[derive(composition_compat::ComponentValue)]
#[component_value(name = "ui.buffer.snapshot", version = 2)]
/// 共享内容的只读状态，不包含窗口宽度或滚动
pub struct BufferSnapshot {
    /// 提供者当前离线，最后内容仍保留
    pub offline: bool,
    /// Buffer数值身份
    pub id: u64,
    /// 内容默认标题
    pub title: String,
    /// 当前内容版本
    pub revision: u64,
    /// 语义原文，不包含边框和布局填充
    pub text: String,
    /// 列表条目数量
    pub items: usize,
}
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
#[derive(composition_compat::ComponentValue)]
#[component_value(name = "ui.window.snapshot", version = 2)]
/// 单个Window的独立状态；多个窗口可引用同一Buffer
pub struct WindowSnapshot {
    /// 当前宽度和页选择对应的已准备正文布局元数据
    #[serde(default)]
    pub document: Option<DocumentLayoutSnapshot>,
    /// Window数值身份
    pub id: u64,
    /// 当前绑定Buffer数值身份
    pub buffer: u64,
    /// 所属Tab数值身份
    pub tab: u64,
    /// 是否为浮动窗口
    pub floating: bool,
    /// 编辑光标的UTF-8字节位置
    pub cursor: usize,
    /// 排版后垂直行偏移
    pub scroll: u16,
    /// 水平终端单元格偏移
    pub horizontal: u16,
    /// 列表/页面选择或编辑选择锚点，具体由内容类型解释
    pub selection: usize,
    /// 是否跟随最新内容
    pub follow: bool,
}
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
#[derive(composition_compat::ComponentValue)]
#[component_value(name = "ui.document.layout_snapshot", version = 2)]
/// 已准备正文的可观察排版元数据，用于验证缓存复用，不触发新布局
pub struct DocumentLayoutSnapshot {
    /// 正文适配树的revision
    pub tree_revision: u64,
    /// 保留节点数
    pub nodes: usize,
    /// 内部文本页数，不是外部Document.pages数量
    pub text_pages: usize,
    /// 排版后屏幕总行数
    pub rows: usize,
    /// 布局列宽，单位为终端单元格
    pub width: u16,
}
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
#[derive(composition_compat::ComponentValue)]
#[component_value(name = "ui.tab.snapshot", version = 2)]
/// 布局页的稳定标识，不等同于业务View或agent
pub struct TabSnapshot {
    /// Tab数值身份
    pub id: u64,
    /// 页签显示名称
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
                text: buffer.content.text(),
                items: buffer.content.items.len(),
            })
            .collect(),
        windows: ui
            .desktop
            .windows()
            .map(|window| WindowSnapshot {
                document: document_layout(ui, window),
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
fn document_layout(
    ui: &crate::Ui,
    window: &crate::framework::Window,
) -> Option<DocumentLayoutSnapshot> {
    let place = ui
        .desktop
        .arrange(ui.last_area)
        .into_iter()
        .find(|place| place.window == window.id)?;
    let width = place
        .area
        .width
        .saturating_sub(crate::render::border(ui, window))
        .max(1);
    ui.wrap_cache
        .borrow()
        .get(&(window.buffer, width, window.viewport.selection))
        .map(|layout| layout.snapshot(width))
}
