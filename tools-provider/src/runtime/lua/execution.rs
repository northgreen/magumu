//! 单次Lua的输入输出孤岛、生命周期等待及取消后的真实排空。
use super::{Error, Result, ToolContext, foreign_error};
use composition_compat::Value as Foreign;
use composition_compat::{
    ComponentValue, Data, Definition, Interfaces, Loader,
};
use composition_core::{FiberId, FiberState, Runtime, Snapshot, View};
use composition_host::{Application, Scope, language::Compiled};
use serde_json::Value;
use std::{cell::RefCell, rc::Rc, time::Duration};

type Output = Rc<RefCell<Option<Foreign>>>;

pub(super) async fn execute(
    app: &Application,
    scope: &Scope,
    compiled: Compiled,
    context: &ToolContext,
    args: Value,
) -> Result<Value> {
    let output: Output = Rc::default();
    let arg = Data::from_json(args)
        .and_then(ComponentValue::into_value)
        .map_err(|error| Error::InvalidArguments(error.to_string()))?;
    let interfaces = Interfaces::default();
    interfaces.declare("tool.input/v2").map_err(foreign_error)?;
    interfaces
        .declare("tool.output/v2")
        .map_err(foreign_error)?;
    let island = Loader::new(app.executor(), interfaces.clone());
    let local = app.executor();
    let slot = output.clone();
    let io = island
        .native(
            Definition {
                name: "tool-io".into(),
                backend: "native".into(),
                source: String::new(),
                inject: vec![],
                provide: vec!["tool.input/v2".into(), "tool.output/v2".into()],
            },
            move |ctx, _| {
                let (arg, slot, local) =
                    (arg.clone(), slot.clone(), local.clone());
                Box::pin(async move {
                    ctx.provide(
                        "tool.input/v2",
                        local.endpoint(move |_, _| {
                            let arg = arg.clone();
                            Box::pin(async move {
                                Ok(composition_compat::Effect::read(arg))
                            })
                        })?,
                    )
                    .await?;
                    ctx.provide(
                        "tool.output/v2",
                        local.endpoint(move |_, value| {
                            let slot = slot.clone();
                            Box::pin(async move {
                                *slot.borrow_mut() = Some(value);
                                Ok(composition_compat::Effect::read(
                                    Foreign::Null,
                                ))
                            })
                        })?,
                    )
                    .await?;
                    Ok(composition_compat::Effect::read(Foreign::Null))
                })
            },
        )
        .map_err(foreign_error)?;
    let parent = scope.context();
    parent
        .spawn(io, View::default())
        .await
        .map_err(foreign_error)?;
    let component = compiled
        .component(
            app,
            Definition {
                name: "lua-tool-call".into(),
                backend: "lua".into(),
                source: String::new(),
                inject: vec!["tool.input/v2".into(), "tool.output/v2".into()],
                provide: vec![],
            },
            interfaces,
        )
        .map_err(foreign_error)?;
    let id = parent
        .spawn(component, View::default())
        .await
        .map_err(foreign_error)?;
    let runtime = app.runtime();
    let snapshot = tokio::select! {
        biased;
        _ = context.cancel.cancelled() => return Err(Error::Cancelled),
        snapshot = tokio::time::timeout(Duration::from_secs(3),
            activated(&runtime, id)) => snapshot.map_err(|_| Error::Language {
                backend: "luajit".into(),
                message: "工具组件未在3秒内完成激活".into(),
            })??,
    };
    if let Some(error) =
        snapshot.get(id).and_then(|status| status.error.clone())
    {
        return Err(Error::Language {
            backend: "luajit".into(),
            message: error.to_string(),
        });
    }
    let value = output
        .borrow_mut()
        .take()
        .ok_or_else(|| Error::InvalidOutput("Lua returned no output".into()))?;
    Data::from_value(value)
        .and_then(Data::into_json)
        .map_err(|error| Error::InvalidOutput(error.to_string()))
}
async fn activated(runtime: &Runtime, id: FiberId) -> Result<Snapshot> {
    let mut lifecycle = runtime.subscribe_lifecycle();
    loop {
        let snapshot = runtime
            .status()
            .await
            .map_err(|error| foreign_error(error.into()))?;
        if snapshot.get(id).is_some_and(|status| {
            matches!(
                status.state,
                FiberState::Active | FiberState::Failed | FiberState::Faulted
            )
        }) {
            return Ok(snapshot);
        }
        lifecycle.changed().await.map_err(|_| {
            foreign_error(composition_core::Error::RuntimeClosed.into())
        })?;
    }
}

/// 一旦接受执行就持有回收责任；生命周期通知避免同步C等待形成忙轮询。
pub(super) async fn drain(runtime: &Runtime, root: FiberId) -> Result<()> {
    let mut changes = runtime.subscribe_lifecycle();
    match runtime.retire(root).await {
        Ok(()) => {}
        Err(composition_core::Error::UnknownFiber(_)) => return Ok(()),
        Err(error) => return Err(foreign_error(error.into())),
    }
    loop {
        let snapshot = runtime
            .status()
            .await
            .map_err(|error| foreign_error(error.into()))?;
        let Some(status) = snapshot.get(root) else {
            return Ok(());
        };
        if snapshot.fibers.iter().any(|fiber| {
            fiber.state == FiberState::Faulted
                && belongs_to(&snapshot, root, fiber.id)
        }) {
            return Err(foreign_error(
                composition_core::Error::Faulted(snapshot).into(),
            ));
        }
        if status.retired
            && matches!(status.state, FiberState::Inactive | FiberState::Failed)
            && status.pending_effects == 0
        {
            match runtime.remove_tree(root).await {
                Ok(()) | Err(composition_core::Error::UnknownFiber(_)) => {
                    return Ok(());
                }
                Err(composition_core::Error::NotRemovable(_)) => {}
                Err(error) => return Err(foreign_error(error.into())),
            }
        }
        changes.changed().await.map_err(|_| {
            foreign_error(composition_core::Error::RuntimeClosed.into())
        })?;
    }
}
fn belongs_to(
    snapshot: &Snapshot,
    root: FiberId,
    mut current: FiberId,
) -> bool {
    for _ in 0..64 {
        if current == root {
            return true;
        }
        let Some(parent) = snapshot.get(current).and_then(|fiber| fiber.parent)
        else {
            return false;
        };
        current = parent;
    }
    false
}
