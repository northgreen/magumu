//! Buffer的保留式显示能力。准备和提交分开，任何await都不持Desktop借用
use super::{authority::Authority, scene_actions};
use crate::{
    framework::BufferId,
    scene::{Batch, Tree},
};
use composition_compat::{
    Contract, Effect, Error, GuestContext, InterfaceId, LocalExecutor, Method, Object, Result,
    Shape, Value,
};
use composition_core::BindingId;
use std::{collections::BTreeMap, sync::Arc};
#[derive(Clone)]
pub(crate) struct Content {
    pub owner: BindingId,
    pub tree: Arc<Tree>,
}
pub fn contract() -> Contract {
    Contract {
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
    }
}
fn foreign(error: impl std::fmt::Display) -> Error {
    Error::Script(error.to_string())
}
#[derive(Clone)]
struct Surface {
    authority: Authority,
    buffer: BufferId,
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
    let surface = Surface { authority, buffer };
    Object::export_owner(
        executor,
        surface.authority.code.clone(),
        contract(),
        move |caller, method, args| {
            let surface = surface.clone();
            Box::pin(async move { surface.dispatch(caller, method, args).await })
        },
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
    async fn dispatch(
        &self,
        caller: GuestContext,
        method: String,
        mut args: Vec<Value>,
    ) -> Result<Effect> {
        let _lease = self.authority.pin(&caller).await?;
        let value = match method.as_str() {
            "revision" => Value::Unsigned(self.current()?.1.revision()),
            "commit" => {
                if caller.is_cleanup() {
                    return Err(foreign("清理阶段不能更新显示树"));
                }
                let Value::String(input) = args.remove(0) else {
                    unreachable!("已校验的显示树JSON参数")
                };
                let prepared = self.prepare(input).await?;
                // 在计算池运行期间可正常收键；提交前拒绝退役owner与已经改变的绑定
                let _lease = self.authority.pin(&caller).await?;
                self.publish(prepared)?
            }
            _ => return Err(Error::UnknownMethod(method)),
        };
        Ok(Effect::read(value))
    }
    async fn prepare(&self, input: String) -> Result<Prepared> {
        if input.len() > 8_388_608 {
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
        let actions =
            scene_actions::snapshot(&self.authority.state.borrow().action_directory, owner);
        let checked_actions = actions.clone();
        let tree_revision = tree.revision();
        let updated = tokio::task::spawn_blocking(move || {
            let batch: Batch = serde_json::from_str(&input).map_err(foreign)?;
            let mut candidate = tree.as_ref().clone();
            candidate.apply(batch, &groups).map_err(foreign)?;
            scene_actions::validate(&candidate, &checked_actions).map_err(foreign)?;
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
    fn publish(&self, prepared: Prepared) -> Result<Value> {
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
        Ok(Value::Unsigned(revision))
    }
}
