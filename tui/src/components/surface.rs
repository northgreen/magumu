//! Buffer的保留式显示能力。提交过程不借用Desktop跨await，提交前重新核对原内容所有者
use super::authority::Authority;
use crate::{
    framework::BufferId,
    scene::{Batch, Tree},
};
use composition_compat::{
    Contract, Effect, Error, InterfaceId, LocalExecutor, Method, Object, Result, Shape, Value,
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
fn current(authority: &Authority, buffer: BufferId) -> Result<(u64, Arc<Tree>)> {
    let ui = authority.state.borrow();
    let content = ui
        .desktop
        .buffer(buffer)
        .ok_or_else(|| foreign("Buffer已删除"))?;
    let tree = content
        .content
        .scene
        .as_ref()
        .filter(|scene| scene.owner == authority.owner.identity())
        .map(|scene| scene.tree.clone())
        .unwrap_or_else(|| Arc::new(Tree::default()));
    Ok((content.revision, tree))
}
pub(super) fn export(
    executor: &LocalExecutor,
    authority: Authority,
    buffer: BufferId,
) -> Result<Object> {
    Object::export_owner(
        executor,
        authority.code.clone(),
        contract(),
        move |caller, method, mut args| {
            let authority = authority.clone();
            Box::pin(async move {
                let _lease = authority.pin(&caller).await?;
                let (buffer_revision, tree) = current(&authority, buffer)?;
                match method.as_str() {
                    "revision" => Ok(Effect::read(Value::Unsigned(tree.revision()))),
                    "commit" => {
                        if caller.is_cleanup() {
                            return Err(foreign("清理阶段不能更新显示树"));
                        }
                        let Value::String(input) = args.remove(0) else {
                            unreachable!()
                        };
                        if input.len() > 8_388_608 {
                            return Err(foreign("显示更新超过8MiB"));
                        }
                        let appearance = authority
                            .state
                            .borrow()
                            .appearance
                            .clone()
                            .ok_or(Error::Closed)?;
                        let groups = appearance.groups(authority.owner.identity());
                        let expected = tree.revision();
                        let updated = tokio::task::spawn_blocking(move || {
                            let batch: Batch = serde_json::from_str(&input).map_err(foreign)?;
                            let mut candidate = tree.as_ref().clone();
                            candidate.apply(batch, &groups).map_err(foreign)?;
                            Ok::<_, Error>(Arc::new(candidate))
                        })
                        .await
                        .map_err(foreign)??;
                        // CPU准备期间允许正常收键；所有权/Buffer或树发生变化就拒绝，绝不重定向
                        let _lease = authority.pin(&caller).await?;
                        let (actual_buffer, actual_tree) = current(&authority, buffer)?;
                        if actual_buffer != buffer_revision || actual_tree.revision() != expected {
                            return Err(Error::RevisionConflict {
                                expected: buffer_revision,
                                actual: actual_buffer,
                            });
                        }
                        let revision = updated.revision();
                        let mut state = authority.state.borrow_mut();
                        let target = state.desktop.buffer_mut(buffer).ok_or(Error::Closed)?;
                        let next = target.revision.checked_add(1).ok_or(Error::Closed)?;
                        target.content.scene = Some(Content {
                            owner: authority.owner.identity(),
                            tree: updated,
                        });
                        target.revision = next;
                        drop(state);
                        authority.touch();
                        Ok(Effect::read(Value::Unsigned(revision)))
                    }
                    _ => Err(Error::UnknownMethod(method)),
                }
            })
        },
    )
}
