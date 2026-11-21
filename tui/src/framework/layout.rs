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
pub enum Axis {
    Horizontal,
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
pub enum SplitSize {
    Percent(u16),
    First(u16),
    Second(u16),
}
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub enum Tile {
    Window(WindowId),
    Split {
        axis: Axis,
        size: SplitSize,
        first: Box<Tile>,
        second: Box<Tile>,
    },
}
impl Tile {
    pub fn split(axis: Axis, size: SplitSize, first: Tile, second: Tile) -> Self {
        Self::Split {
            axis,
            size,
            first: Box::new(first),
            second: Box::new(second),
        }
    }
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
    pub(crate) fn replace(&mut self, target: WindowId, replacement: &Tile) -> bool {
        match self {
            Self::Window(id) if *id == target => {
                *self = replacement.clone();
                true
            }
            Self::Window(_) => false,
            Self::Split { first, second, .. } => {
                first.replace(target, replacement) || second.replace(target, replacement)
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
                (Some(first), Some(second)) => Some(Self::split(axis, size, first, second)),
                (Some(node), None) | (None, Some(node)) => Some(node),
                (None, None) => None,
            },
        }
    }
    pub(crate) fn arrange(
        &self,
        area: Rect,
        min: &impl Fn(WindowId) -> (u16, u16),
        out: &mut Vec<(WindowId, Rect)>,
    ) {
        match self {
            Self::Window(id) => out.push((*id, area)),
            Self::Split {
                axis,
                size,
                first,
                second,
            } => {
                let length = match axis {
                    Axis::Horizontal => area.width,
                    Axis::Vertical => area.height,
                };
                let desired = match size {
                    SplitSize::Percent(p) => {
                        (u32::from(length) * u32::from((*p).min(100)) / 100) as u16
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
                        Rect::new(area.x + cut, area.y, length - cut, area.height),
                    ),
                    Axis::Vertical => (
                        Rect::new(area.x, area.y, area.width, cut),
                        Rect::new(area.x, area.y + cut, area.width, length - cut),
                    ),
                };
                first.arrange(left, min, out);
                second.arrange(right, min, out);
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
