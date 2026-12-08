//! 纯二叉平铺树与单元格尺寸分配；不查询业务状态，不改变窗口身份
use super::WindowId;
use ratatui::layout::Rect;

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
#[component_value(name = "ui.window.axis", version = 2)]
/// 两个子区域的排列方向
pub enum Axis {
    /// 第一块在左，第二块在右
    Horizontal,
    /// 第一块在上，第二块在下
    Vertical,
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
#[component_value(name = "ui.window.split_size", version = 2)]
/// 分割主轴的期望尺寸；受可用空间和窗口最小尺寸约束
pub enum SplitSize {
    /// 第一块占总长度的百分比，最多100
    Percent(u16),
    /// 第一块的固定单元格数
    First(u16),
    /// 第二块的固定单元格数
    Second(u16),
}
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
/// 平铺窗口的二叉拓扑；交给Desktop::set_layout验证完整性后发布
pub enum Tile {
    /// 单个平铺窗口叶
    Window(WindowId),
    /// 按指定主轴划分两棵子树
    Split {
        /// 分割方向
        axis: Axis,
        /// 第一/第二子树的尺寸策略
        size: SplitSize,
        /// 左侧或上侧子树
        first: Box<Tile>,
        /// 右侧或下侧子树
        second: Box<Tile>,
    },
}
impl Tile {
    /// 构造拥有型分割节点；本方法不验证窗口是否属于同一Tab
    pub fn split(
        axis: Axis,
        size: SplitSize,
        first: Tile,
        second: Tile,
    ) -> Self {
        Self::Split {
            axis,
            size,
            first: Box::new(first),
            second: Box::new(second),
        }
    }
    /// 按先第一子树后第二子树的顺序收集叶身份，保留重复项供发布校验
    pub fn windows(&self) -> Vec<WindowId> {
        match self {
            Self::Window(id) => vec![*id],
            Self::Split { first, second, .. } => {
                let mut ids = first.windows();
                ids.extend(second.windows());
                ids
            }
        }
    }
    pub(crate) fn replace(
        &mut self,
        target: WindowId,
        replacement: &Tile,
    ) -> bool {
        match self {
            Self::Window(id) if *id == target => {
                *self = replacement.clone();
                true
            }
            Self::Window(_) => false,
            Self::Split { first, second, .. } => {
                first.replace(target, replacement)
                    || second.replace(target, replacement)
            }
        }
    }
    pub(crate) fn remove(self, target: WindowId) -> Option<Self> {
        match self {
            Self::Window(id) => {
                if id == target {
                    None
                } else {
                    Some(Self::Window(id))
                }
            }
            Self::Split {
                axis,
                size,
                first,
                second,
            } => match (first.remove(target), second.remove(target)) {
                (Some(first), Some(second)) => {
                    Some(Self::split(axis, size, first, second))
                }
                (Some(node), None) | (None, Some(node)) => Some(node),
                (None, None) => None,
            },
        }
    }
    pub(crate) fn arrange(
        &self,
        area: Rect,
        min: &impl Fn(WindowId) -> (u16, u16),
        separator: &impl Fn(WindowId) -> bool,
        out: &mut Vec<(WindowId, Rect)>,
        lines: &mut Vec<Rect>,
    ) {
        match self {
            Self::Window(id) => out.push((*id, area)),
            Self::Split {
                axis,
                size,
                first,
                second,
            } => {
                let total = match axis {
                    Axis::Horizontal => area.width,
                    Axis::Vertical => area.height,
                };
                let gap = u16::from(
                    total > 1
                        && first.windows().into_iter().any(separator)
                        && second.windows().into_iter().any(separator),
                );
                let length = total.saturating_sub(gap);
                let desired = match size {
                    SplitSize::Percent(p) => {
                        (u32::from(length) * u32::from((*p).min(100)) / 100)
                            as u16
                    }
                    SplitSize::First(n) => (*n).min(length),
                    SplitSize::Second(n) => length.saturating_sub(*n),
                };
                let a = first.minimum(min);
                let b = second.minimum(min);
                let (a, b) = match axis {
                    Axis::Horizontal => (a.0, b.0),
                    Axis::Vertical => (a.1, b.1),
                };
                let cut = if a.saturating_add(b) <= length {
                    desired.clamp(a, length - b)
                } else {
                    desired.min(length)
                };
                let (left, right) = match axis {
                    Axis::Horizontal => (
                        Rect::new(area.x, area.y, cut, area.height),
                        Rect::new(
                            area.x + cut + gap,
                            area.y,
                            length - cut,
                            area.height,
                        ),
                    ),
                    Axis::Vertical => (
                        Rect::new(area.x, area.y, area.width, cut),
                        Rect::new(
                            area.x,
                            area.y + cut + gap,
                            area.width,
                            length - cut,
                        ),
                    ),
                };
                if gap > 0 {
                    lines.push(match axis {
                        Axis::Horizontal => {
                            Rect::new(area.x + cut, area.y, 1, area.height)
                        }
                        Axis::Vertical => {
                            Rect::new(area.x, area.y + cut, area.width, 1)
                        }
                    });
                }
                first.arrange(left, min, separator, out, lines);
                second.arrange(right, min, separator, out, lines);
            }
        }
    }
    fn minimum(&self, min: &impl Fn(WindowId) -> (u16, u16)) -> (u16, u16) {
        match self {
            Self::Window(id) => min(*id),
            Self::Split {
                axis,
                first,
                second,
                ..
            } => {
                let a = first.minimum(min);
                let b = second.minimum(min);
                match axis {
                    Axis::Horizontal => (a.0.saturating_add(b.0), a.1.max(b.1)),
                    Axis::Vertical => (a.0.max(b.0), a.1.saturating_add(b.1)),
                }
            }
        }
    }
}
