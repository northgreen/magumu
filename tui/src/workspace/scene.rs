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
pub(crate) fn scroll(
    ui: &mut Ui,
    window: WindowId,
    point: Option<(u16, u16)>,
    delta: i32,
) -> bool {
    scroll_impl(ui, window, point, delta, false)
}
pub(crate) fn animate(
    ui: &mut Ui,
    window: WindowId,
    point: Option<(u16, u16)>,
    delta: i32,
) -> bool {
    scroll_impl(ui, window, point, delta, true)
}
fn scroll_impl(
    ui: &mut Ui,
    window: WindowId,
    point: Option<(u16, u16)>,
    delta: i32,
    smooth: bool,
) -> bool {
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
    let page = view.viewport.selection;
    let owner = ui.desktop.buffer(buffer).unwrap().content.provider;
    let Some(layout) = crate::render::scene_jobs::current_layout(ui, window)
    else {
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
    let target = hit_target(&tree, &layout, state.active, point);
    let Some(target) = target else { return true };
    let Some(bounds) = layout.scroll_bounds.get(&target) else {
        return true;
    };
    state.active = Some(target);
    let offset = state.offsets.entry(target).or_default();
    let key = (window, buffer, Some(target));
    if smooth {
        let moving = ui.scroll_motions.entry(key).or_insert_with(|| {
            super::motion::Moving {
                motion: crate::scroll_motion::Motion::new(
                    offset.y,
                    std::time::Instant::now(),
                ),
                owner,
                scene: Some(tree.identity.clone()),
                page,
            }
        });
        moving.motion.retarget(delta, bounds.height);
        if !moving.motion.active() {
            ui.scroll_motions.remove(&key);
        }
        return true;
    }
    let base = ui
        .scroll_motions
        .remove(&key)
        .map_or(offset.y, |moving| moving.motion.target);
    offset.y = (i64::from(base) + i64::from(delta))
        .clamp(0, i64::from(bounds.height)) as u32;
    if offset.x == 0 && offset.y == 0 {
        state.offsets.remove(&target);
    }
    true
}

fn hit_target(
    tree: &crate::scene::Tree,
    layout: &crate::scene::layout::Layout,
    active: Option<NodeId>,
    point: Option<(u16, u16)>,
) -> Option<NodeId> {
    let Some((x, y)) = point else {
        return active
            .filter(|id| layout.scroll_bounds.contains_key(id))
            .or_else(|| {
                layout
                    .placements
                    .iter()
                    .find(|p| layout.scroll_bounds.contains_key(&p.node))
                    .map(|p| p.node)
            });
    };
    let mut current = layout.hit(x, y);
    while let Some(id) = current {
        if matches!(
            tree.node(id).map(|n| &n.content),
            Some(Content::Scroll { .. })
        ) {
            return Some(id);
        }
        current = tree.parent(id);
    }
    None
}

/// 节点身份和所有者已由窗口运动表复核；树换代或节点删除立即取消。
pub(crate) fn advance(
    ui: &mut Ui,
    key: super::motion::Key,
    moving: &mut super::motion::Moving,
    now: std::time::Instant,
) -> bool {
    let tree = ui
        .desktop
        .buffer(key.1)
        .and_then(|b| b.content.scene.as_ref());
    if tree
        .zip(moving.scene.as_ref())
        .is_none_or(|(tree, identity)| {
            !Arc::ptr_eq(&tree.tree.identity, identity)
        })
    {
        moving.motion.relocate(0, 0);
        return false;
    }
    let Some(layout) = crate::render::scene_jobs::current_layout(ui, key.0)
    else {
        moving.motion.target = 0;
        moving.motion.relocate(0, 0);
        return false;
    };
    let Some(state) = ui.scene_views.get_mut(&(key.0, key.1)) else {
        moving.motion.relocate(0, 0);
        return false;
    };
    let same = state
        .scene
        .as_ref()
        .zip(moving.scene.as_ref())
        .is_some_and(|(a, b)| Arc::ptr_eq(a, b));
    let node = key.2.unwrap();
    let Some(bounds) = layout.scroll_bounds.get(&node).filter(|_| same) else {
        moving.motion.relocate(0, 0);
        return false;
    };
    let offset = state.offsets.entry(node).or_default();
    let old = offset.y;
    offset.y = moving.motion.tick(now, bounds.height);
    old != offset.y
}
pub(crate) fn finish(
    ui: &mut Ui,
    key: super::motion::Key,
    moving: &super::motion::Moving,
) {
    let Some(layout) = crate::render::scene_jobs::current_layout(ui, key.0)
    else {
        return;
    };
    let node = key.2.unwrap();
    if let Some(bounds) = layout.scroll_bounds.get(&node)
        && let Some(state) = ui.scene_views.get_mut(&(key.0, key.1))
        && state
            .scene
            .as_ref()
            .zip(moving.scene.as_ref())
            .is_some_and(|(a, b)| Arc::ptr_eq(a, b))
    {
        state.offsets.entry(node).or_default().y =
            moving.motion.target.min(bounds.height);
    }
}
