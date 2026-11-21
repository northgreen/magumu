//! 显示树滚动状态属于Window；命中后沿父链选择最内层Scroll，不改变共享内容
use crate::{
    Ui,
    framework::WindowId,
    scene::{Content, NodeId, layout::Offset},
};
use std::{collections::BTreeMap, sync::Arc};
#[derive(Clone, Default)]
pub(crate) struct View {
    pub scene: Option<Arc<()>>,
    pub active: Option<NodeId>,
    pub offsets: BTreeMap<NodeId, Offset>,
}
/// 返回true表示这是Surface窗口，即使画面尚未准备或没有可滚动目标也消费该输入
pub(crate) fn scroll(ui: &mut Ui, window: WindowId, point: Option<(u16, u16)>, delta: i32) -> bool {
    let Some(view) = ui.desktop.window(window) else {
        return false;
    };
    let Some(content) = ui
        .desktop
        .buffer(view.buffer)
        .and_then(|buffer| buffer.content.scene.as_ref())
    else {
        return false;
    };
    let tree = content.tree.clone();
    let buffer = view.buffer;
    let Some(layout) = crate::render::scene_jobs::current_layout(ui, window) else {
        return true;
    };
    let state = ui.scene_views.entry((window, buffer)).or_default();
    if state
        .scene
        .as_ref()
        .is_none_or(|scene| !Arc::ptr_eq(scene, &tree.identity))
    {
        *state = View {
            scene: Some(tree.identity.clone()),
            ..Default::default()
        };
    }
    let target = if let Some((x, y)) = point {
        let mut current = layout.hit(x, y);
        let mut found = None;
        while let Some(id) = current {
            if matches!(
                tree.node(id).map(|node| &node.content),
                Some(Content::Scroll { .. })
            ) {
                found = Some(id);
                break;
            }
            current = tree.parent(id);
        }
        found
    } else {
        state
            .active
            .filter(|id| layout.scroll_bounds.contains_key(id))
            .or_else(|| {
                layout
                    .placements
                    .iter()
                    .find(|p| layout.scroll_bounds.contains_key(&p.node))
                    .map(|p| p.node)
            })
    };
    let Some(target) = target else { return true };
    let Some(bounds) = layout.scroll_bounds.get(&target) else {
        return true;
    };
    state.active = Some(target);
    let offset = state.offsets.entry(target).or_default();
    offset.y = (i64::from(offset.y) + i64::from(delta)).clamp(0, i64::from(bounds.height)) as u32;
    if offset.x == 0 && offset.y == 0 {
        state.offsets.remove(&target);
    }
    true
}
