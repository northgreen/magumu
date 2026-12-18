//! 与 agent 业务无关的内容、视口和布局管理；Ratatui 仅提供矩形坐标
//!
//! Buffer共享内容，Window独占光标/滚动/选择，Tab只组织窗口布局与模态范围。
//! 关闭视图不删除Buffer；内容提供者替换不能重建用户窗口或清空草稿
mod desktop;
mod focus;
mod layout;
mod lifecycle;
mod membership;
mod selection;
pub use desktop::*;
pub use layout::*;
use ratatui::layout::Rect;
pub use selection::*;

#[derive(
    Clone,
    Copy,
    Debug,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    serde::Serialize,
    serde::Deserialize,
    composition_compat::ComponentValue,
)]
#[component_value(name = "ui.buffer.id", version = 2)]
/// Desktop内的共享内容身份；数值不代表窗口或业务agent身份
pub struct BufferId(pub u64);
#[derive(
    Clone,
    Copy,
    Debug,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    serde::Serialize,
    serde::Deserialize,
    composition_compat::ComponentValue,
)]
#[component_value(name = "ui.window.id", version = 2)]
/// Desktop内的视图身份；分割产生新身份，浮动/平铺转换保留身份
pub struct WindowId(pub u64);
#[derive(
    Clone,
    Copy,
    Debug,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    serde::Serialize,
    serde::Deserialize,
    composition_compat::ComponentValue,
)]
#[component_value(name = "ui.tab.id", version = 2)]
/// Desktop内的布局页身份；Tab不拥有Buffer的内容生命周期
pub struct TabId(pub u64);

/// 稳定身份的共享内容；revision用于拒绝迟到更新及失效排版缓存
#[derive(Clone)]
pub struct Buffer<B> {
    /// 由Desktop分配的稳定身份
    pub id: BufferId,
    /// 默认窗口标题
    pub title: String,
    /// update_buffer成功后的内容版本，从零开始
    pub revision: u64,
    /// 宿主拥有的业务内容，不包含视口几何
    pub content: B,
}
/// 单个窗口的视图状态，同一Buffer的其他窗口不受其滚动和选择影响
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
#[derive(composition_compat::ComponentValue)]
#[component_value(name = "ui.window.viewport", version = 2)]
pub struct Viewport {
    /// 垂直偏移，单位为排版后的终端行
    pub scroll: u16,
    /// 水平偏移，单位为终端单元格
    pub horizontal: u16,
    /// 编辑光标的UTF-8字节位置；由宿主校验边界
    pub cursor: usize,
    /// 内容选择值；列表/分页为零起点索引，编辑选择由宿主解释
    pub selection: usize,
    /// 跟随最新内容；手动上滚退出跟随，到底部才恢复
    pub follow: bool,
}
impl Default for Viewport {
    fn default() -> Self {
        Self {
            scroll: 0,
            horizontal: 0,
            cursor: 0,
            selection: 0,
            follow: true,
        }
    }
}
/// 窗口的布局形态；两种形态使用同一WindowId和BufferId
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WindowMode {
    /// 由Tab的二叉分割树分配矩形
    Tiled,
    /// 由锚点、层级和模态规则分配矩形
    Floating(FloatPlacement),
}
/// 单一Buffer的独立视图；可变拓扑只能由Desktop生命周期方法维护
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Window {
    /// 视图身份
    pub id: WindowId,
    /// 当前展示的共享内容
    pub buffer: BufferId,
    /// 可选内容页签；身份引用由本窗口持有，与布局Tab分别管理。
    pub buffer_tabs: Option<Vec<BufferId>>,
    /// 回切状态同时持有内容引用；显式关闭内容或销毁窗口时释放。
    pub(crate) buffer_views: std::collections::BTreeMap<
        BufferId,
        (Viewport, OutputSelection, Option<ReadingAnchor>),
    >,
    pub(crate) reading_anchor: Option<ReadingAnchor>,
    /// 本窗口的滚动、编辑光标和选择
    pub viewport: Viewport,
    /// 只读正文的源锚点选区；独立于编辑与列表选择。
    pub output_selection: OutputSelection,
    /// 是否接受键盘焦点；不影响鼠标遮挡命中
    pub focusable: bool,
    /// 覆盖Buffer标题；None使用内容默认标题
    pub title: Option<String>,
    /// 窗口局部装饰；独立于Buffer内容与焦点/模态语义。
    pub options: WindowOptions,
    /// 期望最小列数；屏幕不足时允许缩至零
    pub min_width: u16,
    /// 期望最小行数；屏幕不足时允许缩至零
    pub min_height: u16,
}
/// 源行及其原始折行内偏移；屏幕映射改变时保留原始阅读意图。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ReadingAnchor {
    pub line: usize,
    pub row: usize,
    pub page: usize,
    pub mapped_scroll: u16,
}
/// 窗口的视觉策略；不包含颜色，所有装饰均引用独立主题的高亮组。
#[derive(
    Clone,
    Copy,
    Debug,
    PartialEq,
    Eq,
    serde::Serialize,
    serde::Deserialize,
    composition_compat::ComponentValue,
)]
#[serde(deny_unknown_fields)]
#[component_value(name = "ui.window.options", version = 2)]
pub struct WindowOptions {
    /// 是否保留四周边框；影响正文矩形、鼠标命中和滚动高度。
    pub border: bool,
    /// 是否显示标题；关闭不改变窗口身份或内容。
    pub title: bool,
    /// 参与平铺共享分割线；两侧均启用时才占用一列或一行。
    pub separator: bool,
    /// 是否显示内容页签栏；隐藏时保留内容引用和键盘切换能力。
    pub tab_bar: bool,
    /// 浮窗遮罩；不授予模态输入，也不会改写背后Buffer的样式。
    pub backdrop: Backdrop,
}
impl Default for WindowOptions {
    fn default() -> Self {
        Self {
            border: true,
            title: true,
            separator: false,
            tab_bar: true,
            backdrop: Backdrop::None,
        }
    }
}
impl Window {
    /// 查询当前及后台内容的有效引用。
    pub fn holds_buffer(&self, buffer: BufferId) -> bool {
        self.buffer == buffer
            || self
                .buffer_tabs
                .as_ref()
                .is_some_and(|tabs| tabs.contains(&buffer))
    }
    /// 本窗口是否启用已配置的内容页签栏，独立于内容类型。
    pub fn has_tab_bar(&self) -> bool {
        self.options.tab_bar && self.buffer_tabs.is_some()
    }
    /// 标题和边框的绘制区域，位于内容页签下方。
    pub(crate) fn decoration_rect(&self, area: Rect) -> Rect {
        let tabs = u16::from(self.has_tab_bar()).min(area.height);
        Rect::new(area.x, area.y + tabs, area.width, area.height - tabs)
    }

    /// 所有排版、命中和光标共用的正文矩形，单位为终端单元格。
    pub fn content_rect(&self, area: Rect) -> Rect {
        self.options.content_rect(self.decoration_rect(area))
    }
}
impl WindowOptions {
    /// 依据装饰选项计算正文矩形；Window与候选菜单共用这一坐标合同。
    pub fn content_rect(self, area: Rect) -> Rect {
        if self.border {
            return area.inner(ratatui::layout::Margin::new(1, 1));
        }
        let title = u16::from(self.title).min(area.height);
        Rect::new(area.x, area.y + title, area.width, area.height - title)
    }
}
/// 浮窗背后内容的强调策略，具体样式由主题提供。
#[derive(
    Clone,
    Copy,
    Debug,
    PartialEq,
    Eq,
    serde::Serialize,
    serde::Deserialize,
    composition_compat::ComponentValue,
)]
#[component_value(name = "ui.window.backdrop", version = 1)]
pub enum Backdrop {
    /// 不改变背景，适用于补全菜单与非模态短暂提示。
    None,
    /// 降低下层画面对比度；从当前帧重新合成，关闭后自动恢复。
    Dim,
}
/// 组织平铺树、浮动栈和页内焦点，不持有业务内容
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tab {
    /// 布局页身份
    pub id: TabId,
    /// 页签显示名称
    pub name: String,
    /// 包含该页全部平铺窗口且每个恰好一次的分割树
    pub layout: Option<Tile>,
    /// 页内保存的焦点；实际可用焦点还须经过模态过滤
    pub focus: Option<WindowId>,
    pub(crate) floats: Vec<WindowId>,
    /// 本布局持有的窗口成员及局部形态。
    pub members: std::collections::BTreeMap<WindowId, TabWindow>,
}
/// Window在指定Tab中的布局状态；内容引用归全局Window持有。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TabWindow {
    /// 本布局中的平铺或浮动位置。
    pub mode: WindowMode,
    pub(crate) return_focus: Option<WindowId>,
    pub(crate) dock_layout: Option<Tile>,
}
#[derive(
    Clone,
    Copy,
    Debug,
    PartialEq,
    Eq,
    serde::Serialize,
    serde::Deserialize,
    composition_compat::ComponentValue,
)]
#[component_value(name = "ui.window.anchor", version = 2)]
/// 浮窗定位的参考矩形，窗口锚点必须属于同一Tab且无环
pub enum Anchor {
    /// 当前Tab的完整可用区域
    Tab,
    /// 指定窗口的布局矩形
    Window(WindowId),
}
#[derive(
    Clone,
    Copy,
    Debug,
    PartialEq,
    Eq,
    serde::Serialize,
    serde::Deserialize,
    composition_compat::ComponentValue,
)]
#[component_value(name = "ui.window.align", version = 2)]
/// 浮窗相对于锚点的位置；最终矩形仍被夹紧到Tab边界
pub enum Align {
    /// 双轴居中
    Center,
    /// 左上角重合
    TopLeft,
    /// 右上角重合
    TopRight,
    /// 右下角重合
    BottomRight,
    /// 锚点上方，左边对齐
    AboveLeft,
    /// 锚点下方，左边对齐
    BelowLeft,
}
#[derive(
    Clone,
    Copy,
    Debug,
    PartialEq,
    Eq,
    serde::Serialize,
    serde::Deserialize,
    composition_compat::ComponentValue,
)]
#[component_value(name = "ui.window.dimension", version = 2)]
/// 相对于锚点的长度；百分比在解析时限制到100
pub enum Dimension {
    /// 终端单元格数
    Cells(u16),
    /// 锚点对应轴长度的百分比
    Percent(u16),
}
impl Dimension {
    pub(crate) fn resolve(self, available: u16) -> u16 {
        match self {
            Self::Cells(n) => n,
            Self::Percent(p) => {
                (u32::from(available) * u32::from(p.min(100)) / 100) as u16
            }
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
#[derive(composition_compat::ComponentValue)]
#[component_value(name = "ui.window.placement", version = 2)]
/// 浮窗的定位和交互规则；模态窗口必须允许获取焦点
pub struct FloatPlacement {
    /// 尺寸和位置的参考对象
    pub anchor: Anchor,
    /// 相对于参考矩形的对齐方式
    pub align: Align,
    /// 列数或相对宽度
    pub width: Dimension,
    /// 行数或相对高度
    pub height: Dimension,
    /// 对齐后横向偏移，单位为单元格
    pub offset_x: i16,
    /// 对齐后纵向偏移，单位为行
    pub offset_y: i16,
    /// 越大越靠上；同层按浮动栈顺序排列
    pub layer: i16,
    /// 阻止其下方窗口交互和跨Tab切换
    pub modal: bool,
}
impl Default for FloatPlacement {
    fn default() -> Self {
        Self {
            anchor: Anchor::Tab,
            align: Align::Center,
            width: Dimension::Percent(80),
            height: Dimension::Percent(75),
            offset_x: 0,
            offset_y: 0,
            layer: 100,
            modal: false,
        }
    }
}
impl FloatPlacement {
    pub(crate) fn rect(
        &self,
        anchor: Rect,
        bounds: Rect,
        min_width: u16,
        min_height: u16,
    ) -> Rect {
        let width = self
            .width
            .resolve(anchor.width)
            .max(min_width)
            .min(bounds.width);
        let height = self
            .height
            .resolve(anchor.height)
            .max(min_height)
            .min(bounds.height);
        let (x, y) = match self.align {
            Align::Center => (
                i32::from(anchor.x)
                    + (i32::from(anchor.width) - i32::from(width)) / 2,
                i32::from(anchor.y)
                    + (i32::from(anchor.height) - i32::from(height)) / 2,
            ),
            Align::TopLeft => (i32::from(anchor.x), i32::from(anchor.y)),
            Align::TopRight => (
                i32::from(anchor.right()) - i32::from(width),
                i32::from(anchor.y),
            ),
            Align::BottomRight => (
                i32::from(anchor.right()) - i32::from(width),
                i32::from(anchor.bottom()) - i32::from(height),
            ),
            Align::AboveLeft => {
                (i32::from(anchor.x), i32::from(anchor.y) - i32::from(height))
            }
            Align::BelowLeft => {
                (i32::from(anchor.x), i32::from(anchor.bottom()))
            }
        };
        Rect::new(
            (x + i32::from(self.offset_x)).clamp(
                i32::from(bounds.x),
                i32::from(bounds.right().saturating_sub(width)),
            ) as u16,
            (y + i32::from(self.offset_y)).clamp(
                i32::from(bounds.y),
                i32::from(bounds.bottom().saturating_sub(height)),
            ) as u16,
            width,
            height,
        )
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
/// 框架拒绝操作的原因；不包含业务权限、模型或内容解析错误
pub enum FrameworkError {
    /// Buffer身份不存在
    UnknownBuffer,
    /// Window身份不存在
    UnknownWindow,
    /// Tab身份不存在
    UnknownTab,
    /// 仍有窗口引用待删除内容
    BufferInUse,
    /// 该操作要求平铺窗口
    NotTiled,
    /// 该操作要求浮动窗口
    NotFloating,
    /// 分割树身份不完整/重复，或模态浮窗不可聚焦
    InvalidLayout,
    /// 锚点不存在、跨Tab、自引用或形成环
    InvalidAnchor,
    /// 当前模态范围阻止操作
    ModalBlocked,
    /// 窗口禁止获取键盘焦点
    NotFocusable,
    /// 不能聚焦非活动Tab的窗口
    InactiveTab,
}
impl std::fmt::Display for FrameworkError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for FrameworkError {}
/// 仅承载窗口框架错误的结果
pub type FrameworkResult<T> = std::result::Result<T, FrameworkError>;
/// 一次只读布局计算的输出；不写回Window或Buffer
#[derive(Clone, Copy, Debug)]
pub struct Placement {
    /// 被布局的窗口
    pub window: WindowId,
    /// 终端单元格矩形，可能为空
    pub area: Rect,
    /// 是否位于平铺树之上的浮动栈
    pub floating: bool,
}
