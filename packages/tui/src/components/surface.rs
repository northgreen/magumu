//! Buffer的保留式显示能力。准备和提交分开，任何await都不持Desktop借用
use super::{authority::Authority, scene_actions};
use crate::{
    framework::BufferId,
    scene::{Batch, Tree},
};
use composition_compat::{
    Contract, Error, ExportObject, GuestContext, LocalExecutor, Object, Result,
    component_interface,
};
use composition_core::BindingId;
use std::{rc::Rc, sync::Arc};
#[cfg(test)]
mod tests {
    use super::*;
    use composition_compat::{InterfaceId, Method, Shape};
    use std::collections::BTreeMap;
    #[test]
    fn generated_surface_keeps_previous_wire_contract() {
        let mut previous = Contract {
            interface: InterfaceId {
                namespace: "ui".into(),
                name: "surface".into(),
                major: 1,
            },
            types: BTreeMap::new(),
            methods: BTreeMap::from([
                (
                    "revision".into(),
                    Method {
                        arguments: vec![],
                        output: Shape::Integer {
                            signed: false,
                            bits: 64,
                        },
                    },
                ),
                (
                    "commit".into(),
                    Method {
                        arguments: vec![Shape::String],
                        output: Shape::Integer {
                            signed: false,
                            bits: 64,
                        },
                    },
                ),
            ]),
        };
        use composition_compat::ComponentValue;
        previous.interface.major = 2;
        previous.methods.get_mut("commit").unwrap().arguments =
            vec![Batch::shape(&mut previous.types)];
        assert_eq!(
            contract().fingerprint().unwrap(),
            previous.fingerprint().unwrap()
        );
    }
}
#[derive(Clone)]
pub(crate) struct Content {
    pub owner: BindingId,
    pub tree: Arc<Tree>,
}
/// 返回保留式Surface的稳定v2契约
pub fn contract() -> Contract {
    Surface::contract()
}
fn foreign(error: impl std::fmt::Display) -> Error {
    Error::Script(error.to_string())
}
#[derive(Clone)]
/// 绑定原内容owner和Buffer的场景更新能力，不持窗口滚动状态
pub struct Surface {
    authority: Authority,
    buffer: BufferId,
}
#[component_interface(namespace = "ui", name = "surface", version = 2)]
impl Surface {
    /// pin原owner后读树版本；尚无本owner场景时为零
    pub async fn revision(&self, caller: GuestContext) -> Result<u64> {
        let _lease = self.authority.pin(&caller).await?;
        Ok(self.current()?.1.revision())
    }
    /// 计算池验证候选，重新pin并复核Buffer/树版本和动作注册后一次发布
    ///
    /// 返回新树版本；冲突返回RevisionConflict，清理/坏树/动作失效返回Script，
    /// 租约错误保留core类型。失败保持旧画面，跨await不持Ui借用
    pub async fn commit(
        &self,
        caller: GuestContext,
        batch: Batch,
    ) -> Result<u64> {
        let _lease = self.authority.pin(&caller).await?;
        if caller.is_cleanup() {
            return Err(foreign("清理阶段不能更新显示树"));
        }
        let prepared = self.prepare(batch).await?;
        // 计算池运行期间可收键；必须再次核对原内容owner与绑定，不能仅信任初次pin
        let _commit_lease = self.authority.pin(&caller).await?;
        self.publish(prepared)
    }
}
struct Prepared {
    buffer_revision: u64,
    tree_revision: u64,
    tree: Arc<Tree>,
    actions: Arc<scene_actions::Actions>,
}
pub(super) fn export(
    executor: &LocalExecutor,
    authority: Authority,
    buffer: BufferId,
) -> Result<Object> {
    let code = authority.code.clone();
    Rc::new(Surface { authority, buffer }).export_owned(
        executor,
        code,
        contract().interface,
    )
}
impl Surface {
    fn current(&self) -> Result<(u64, Arc<Tree>)> {
        let ui = self.authority.state.borrow();
        let buffer = ui
            .desktop
            .buffer(self.buffer)
            .ok_or_else(|| foreign("Buffer已删除"))?;
        let tree = buffer
            .content
            .scene
            .as_ref()
            .filter(|scene| scene.owner == self.authority.owner.identity())
            .map(|scene| scene.tree.clone())
            .unwrap_or_else(|| Arc::new(Tree::default()));
        Ok((buffer.revision, tree))
    }

    async fn prepare(&self, batch: Batch) -> Result<Prepared> {
        if batch.edits.len() > 8192 {
            return Err(foreign("每批显示更新最多8192项"));
        }
        if batch.payload_size() > 8_388_608 {
            return Err(foreign("显示更新超过8MiB"));
        }
        let (buffer_revision, tree) = self.current()?;
        let owner = self.authority.owner.identity();
        let appearance = self
            .authority
            .state
            .borrow()
            .appearance
            .clone()
            .ok_or(Error::Closed)?;
        let groups = appearance.groups(owner);
        let actions = scene_actions::snapshot(
            &self.authority.state.borrow().action_directory,
            owner,
        );
        let checked_actions = actions.clone();
        let tree_revision = tree.revision();
        let updated = tokio::task::spawn_blocking(move || {
            let mut candidate = tree.as_ref().clone();
            candidate.apply(batch, &groups).map_err(foreign)?;
            scene_actions::validate(&candidate, &checked_actions)
                .map_err(foreign)?;
            Ok::<_, Error>(Arc::new(candidate))
        })
        .await
        .map_err(foreign)??;
        Ok(Prepared {
            buffer_revision,
            tree_revision,
            tree: updated,
            actions,
        })
    }
    fn publish(&self, prepared: Prepared) -> Result<u64> {
        let (actual_buffer, actual_tree) = self.current()?;
        if actual_buffer != prepared.buffer_revision
            || actual_tree.revision() != prepared.tree_revision
        {
            return Err(Error::RevisionConflict {
                expected: prepared.buffer_revision,
                actual: actual_buffer,
            });
        }
        let mut ui = self.authority.state.borrow_mut();
        if !scene_actions::unchanged(
            &ui,
            &prepared.tree,
            self.authority.owner.identity(),
            &prepared.actions,
        ) {
            return Err(foreign("节点动作注册在准备期间已改变"));
        }
        let target = ui.desktop.buffer_mut(self.buffer).ok_or(Error::Closed)?;
        let next = target.revision.checked_add(1).ok_or(Error::Closed)?;
        let revision = prepared.tree.revision();
        target.content.scene = Some(Content {
            owner: self.authority.owner.identity(),
            tree: prepared.tree,
        });
        target.revision = next;
        drop(ui);
        self.authority.touch();
        Ok(revision)
    }
}
