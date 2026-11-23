//! 与 agent 业务无关的内容、视口和布局管理；Ratatui 仅提供矩形坐标
//!
//! Buffer共享内容，Window独占光标/滚动/选择，Tab只组织窗口布局与模态范围。
//! 关闭视图不删除Buffer；内容提供者替换不能重建用户窗口或清空草稿
mod desktop;
mod focus;
mod layout;
pub use desktop::*;
pub use layout::*;
use ratatui::layout::Rect;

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
pub struct TabId(pub u64);

/// 稳定身份的共享内容；revision用于拒绝迟到更新及失效排版缓存
#[derive(Clone)]
pub struct Buffer<B> {
    pub id: BufferId,
    pub title: String,
    pub revision: u64,
    pub content: B,
}
/// 单个窗口的视图状态，同一Buffer的其他窗口不受其滚动和选择影响
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
#[derive(composition_compat::ComponentValue)]
#[component_value(name = "ui.window.viewport", version = 2)]
pub struct Viewport {
    pub scroll: u16,
    pub horizontal: u16,
    pub cursor: usize,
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
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WindowMode {
    Tiled,
    Floating(FloatPlacement),
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Window {
    pub id: WindowId,
    pub tab: TabId,
    pub buffer: BufferId,
    pub viewport: Viewport,
    pub mode: WindowMode,
    pub focusable: bool,
    pub title: Option<String>,
    pub border: bool,
    pub min_width: u16,
    pub min_height: u16,
    pub(crate) return_focus: Option<WindowId>,
    pub(crate) dock_layout: Option<Tile>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tab {
    pub id: TabId,
    pub name: String,
    pub layout: Option<Tile>,
    pub focus: Option<WindowId>,
    pub(crate) floats: Vec<WindowId>,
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
pub enum Anchor {
    Tab,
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
pub enum Align {
    Center,
    TopLeft,
    TopRight,
    BottomRight,
    AboveLeft,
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
pub enum Dimension {
    Cells(u16),
    Percent(u16),
}
impl Dimension {
    pub(crate) fn resolve(self, available: u16) -> u16 {
        match self {
            Self::Cells(n) => n,
            Self::Percent(p) => (u32::from(available) * u32::from(p.min(100)) / 100) as u16,
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
#[derive(composition_compat::ComponentValue)]
#[component_value(name = "ui.window.placement", version = 2)]
pub struct FloatPlacement {
    pub anchor: Anchor,
    pub align: Align,
    pub width: Dimension,
    pub height: Dimension,
    pub offset_x: i16,
    pub offset_y: i16,
    pub layer: i16,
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
    pub(crate) fn rect(&self, anchor: Rect, bounds: Rect, min_width: u16, min_height: u16) -> Rect {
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
                i32::from(anchor.x) + (i32::from(anchor.width) - i32::from(width)) / 2,
                i32::from(anchor.y) + (i32::from(anchor.height) - i32::from(height)) / 2,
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
            Align::AboveLeft => (i32::from(anchor.x), i32::from(anchor.y) - i32::from(height)),
            Align::BelowLeft => (i32::from(anchor.x), i32::from(anchor.bottom())),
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
pub enum FrameworkError {
    UnknownBuffer,
    UnknownWindow,
    UnknownTab,
    BufferInUse,
    NotTiled,
    NotFloating,
    InvalidLayout,
    InvalidAnchor,
    ModalBlocked,
    NotFocusable,
    InactiveTab,
}
impl std::fmt::Display for FrameworkError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for FrameworkError {}
pub type FrameworkResult<T> = std::result::Result<T, FrameworkError>;
#[derive(Clone, Copy, Debug)]
pub struct Placement {
    pub window: WindowId,
    pub area: Rect,
    pub floating: bool,
}
