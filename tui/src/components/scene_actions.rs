//! 节点交互复用ActionRegistry。显示树不授予命令控制，点击只调用原内容提供者注册的动作
use super::action_registry::{Descriptor, Directory};
use crate::{
    Ui,
    framework::{BufferId, WindowId},
    scene::{Action, NodeId, Tree},
};
use composition_compat::ComponentValue;
use composition_core::BindingId;
use magumu_orchestration::{Error, Result};
use std::{collections::BTreeMap, sync::Arc};
pub(super) type Actions = BTreeMap<String, (Descriptor, u64)>;
pub(super) fn snapshot(
    directory: &Directory,
    owner: BindingId,
) -> Arc<Actions> {
    Arc::new(
        directory
            .entries
            .owned_entries(owner)
            .iter()
            .filter(|(_, entry)| entry.owner.identity() == owner)
            .map(|(name, entry)| {
                (
                    name.clone(),
                    (entry.descriptor.clone(), entry.handler.identity()),
                )
            })
            .collect(),
    )
}
/// 参数转换和Schema检查在Surface的计算池任务中执行，不占收键线程
pub(super) fn validate(tree: &Tree, actions: &Actions) -> Result<()> {
    for action in tree.nodes().filter_map(|node| node.click.as_ref()) {
        let (descriptor, _) = actions.get(&action.id).ok_or_else(|| {
            Error::PermissionDenied("节点未获授此动作".into())
        })?;
        if descriptor.version != action.version {
            return Err(Error::InvalidArguments("节点动作版本不匹配".into()));
        }
        let value = super::data_tree::DataTree(action.arguments.clone())
            .into_value()
            .map_err(|error| Error::InvalidArguments(error.to_string()))?;
        descriptor
            .argument_contract()
            .check_arguments("args", &[value])
            .map_err(|error| Error::InvalidArguments(error.to_string()))?;
    }
    Ok(())
}
pub(super) fn unchanged(
    ui: &Ui,
    tree: &Tree,
    owner: BindingId,
    actions: &Actions,
) -> bool {
    let entries = ui.action_directory.entries.owned_entries(owner);
    tree.nodes()
        .filter_map(|node| node.click.as_ref())
        .all(|action| {
            actions.get(&action.id).is_some_and(|(_, expected)| {
                entries.get(&action.id).is_some_and(|entry| {
                    entry.owner.identity() == owner
                        && entry.descriptor.version == action.version
                        && entry.handler.identity() == *expected
                })
            })
        })
}
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
#[derive(composition_compat::ComponentValue)]
#[component_value(name = "ui.scene.node_event", version = 2)]
/// 已展示场景中的原始点击位置；实际派发还须复核场景身份和原owner
pub struct NodeEvent {
    /// 原节点身份，不能重定向到另一棵树的同名节点
    pub node: NodeId,
    /// 点击时已展示树的版本
    pub revision: u64,
}
/// 原点击目标仅在原场景/内容owner/树revision上有效，焦点改变或重绘后的同名节点不能接管
#[derive(Clone)]
pub(super) struct Target {
    pub event: NodeEvent,
    window: WindowId,
    buffer: BufferId,
    tree: Arc<Tree>,
    owner: BindingId,
    action: String,
    version: u32,
    handler: u64,
}
impl Target {
    pub fn valid(&self, ui: &Ui) -> bool {
        let Some(window) = ui.desktop.window(self.window) else {
            return false;
        };
        let Some(scene) = ui
            .desktop
            .buffer(self.buffer)
            .and_then(|buffer| buffer.content.scene.as_ref())
        else {
            return false;
        };
        window.buffer == self.buffer
            && scene.owner == self.owner
            && Arc::ptr_eq(&scene.tree.identity, &self.tree.identity)
            && scene.tree.revision() == self.event.revision
            && ui
                .action_directory
                .entries
                .borrow()
                .get(&self.action)
                .is_some_and(|entry| {
                    entry.owner.identity() == self.owner
                        && entry.descriptor.version == self.version
                        && entry.handler.identity() == self.handler
                })
    }
}
pub(super) struct Click {
    pub target: Target,
    pub action: Action,
}
pub(super) fn hit(ui: &Ui, x: u16, y: u16) -> Option<Click> {
    let window = ui.desktop.hit_test(ui.last_area, x, y)?;
    let view = ui.desktop.window(window)?;
    let scene = ui.desktop.buffer(view.buffer)?.content.scene.as_ref()?;
    let layout = crate::render::scene_jobs::current_layout(ui, window)?;
    let mut current = layout.hit(x, y);
    while let Some(node) = current {
        let value = scene.tree.node(node)?;
        if let Some(action) = &value.click {
            let entries = ui.action_directory.entries.borrow();
            let entry = entries.get(&action.id)?;
            if entry.owner.identity() != scene.owner
                || entry.descriptor.version != action.version
            {
                return None;
            }
            return Some(Click {
                action: action.clone(),
                target: Target {
                    event: NodeEvent {
                        node,
                        revision: scene.tree.revision(),
                    },
                    window,
                    buffer: view.buffer,
                    tree: scene.tree.clone(),
                    owner: scene.owner,
                    action: action.id.clone(),
                    version: action.version,
                    handler: entry.handler.identity(),
                },
            });
        }
        current = scene.tree.parent(node);
    }
    None
}
