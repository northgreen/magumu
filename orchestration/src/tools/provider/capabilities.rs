//! 将已由Actor授权的单次调用投影为受限提供者能力。
use super::bridge;
use crate::{Application, Error, Result, ToolContext};
use composition_compat::portable::{CallContext, ServiceRef};
use magumu_tools_provider::capabilities::{
    Authorization, Capabilities, Invocation, Progress,
};
use magumu_tools_provider::resources::Accounting;
use magumu_tools_provider::workspace::{Workspace, WorkspaceLease};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

type ToolError = magumu_tools_provider::Error;
pub(crate) type AccountingErrors = Rc<RefCell<Option<Error>>>;
type ChildBirths = Rc<RefCell<std::collections::BTreeMap<u32, u64>>>;

#[cfg(test)]
#[path = "capabilities_tests.rs"]
mod tests;

pub(crate) fn accounting(
    application: &Application,
    run: crate::Id,
    failures: AccountingErrors,
) -> Accounting {
    let child_app = application.clone();
    let finish_app = application.clone();
    let child_failures = failures.clone();
    Accounting {
        child: Rc::new(move |_, pid| {
            let application = child_app.clone();
            let failures = child_failures.clone();
            Box::pin(async move {
                Ok(remember(
                    crate::resources::child(&application, run, pid).await,
                    &failures,
                ))
            })
        }),
        finish: Rc::new(move |_, (pid, cpu)| {
            let application = finish_app.clone();
            let failures = failures.clone();
            Box::pin(async move {
                Ok(remember(
                    crate::resources::finish_child(&application, run, pid, cpu)
                        .await,
                    &failures,
                ))
            })
        }),
    }
}
fn remember(
    result: Result<()>,
    failures: &AccountingErrors,
) -> magumu_tools_provider::Result<()> {
    result.map_err(|error| {
        let message = error.to_string();
        let mut first = failures.borrow_mut();
        if first.is_none() {
            *first = Some(error);
        }
        ToolError::Protocol(message)
    })
}

pub(crate) fn session_accounting(
    application: &Application,
    owner: String,
    failures: AccountingErrors,
) -> Accounting {
    let children = Rc::new(RefCell::new(std::collections::BTreeMap::new()));
    let child_ids = children.clone();
    let child_app = application.clone();
    let finish_app = application.clone();
    let child_owner = owner.clone();
    let child_failures = failures.clone();
    Accounting {
        child: Rc::new(move |_, pid| {
            let app = child_app.clone();
            let owner = child_owner.clone();
            let children = child_ids.clone();
            let failures = child_failures.clone();
            Box::pin(async move {
                let result =
                    crate::resources::session_bridge::child(&app, owner, pid)
                        .await;
                Ok(remember(
                    result.map(|birth| {
                        if let Some(birth) = birth {
                            children.borrow_mut().insert(pid, birth);
                        }
                    }),
                    &failures,
                ))
            })
        }),
        finish: Rc::new(move |_, (pid, cpu)| {
            let app = finish_app.clone();
            let owner = owner.clone();
            let children = children.clone();
            let failures = failures.clone();
            Box::pin(async move {
                let result =
                    finish_registered(children, pid, |birth| async move {
                        crate::resources::session_bridge::finish(
                            &app, owner, pid, birth, cpu,
                        )
                        .await
                    })
                    .await;
                Ok(remember(result, &failures))
            })
        }),
    }
}

async fn finish_registered<F: std::future::Future<Output = Result<()>>>(
    children: ChildBirths,
    pid: u32,
    finish: impl FnOnce(u64) -> F,
) -> Result<()> {
    let birth = children.borrow().get(&pid).copied();
    let Some(birth) = birth else { return Ok(()) };
    finish(birth).await?;
    let mut children = children.borrow_mut();
    if children.get(&pid) == Some(&birth) {
        children.remove(&pid);
    }
    Ok(())
}
fn workspace(context: &ToolContext) -> Workspace {
    let resolve_context = context.clone();
    let root = context.workspace.clone();
    Workspace {
        root: Rc::new(move |_, ()| {
            let root = root.clone();
            Box::pin(async move { Ok(Ok(root.into())) })
        }),
        resolve: Rc::new(move |_, (path, create)| {
            let context = resolve_context.clone();
            Box::pin(async move {
                Ok(crate::components::workspace::resolve_tool(
                    &context, path, create,
                )
                .await
                .map(Into::into)
                .map_err(file_error))
            })
        }),
        // 旧wire调用作用域已持有串行锁，此能力只投影已有租约。
        acquire: Rc::new(move |ctx, _| {
            Box::pin(async move {
                let lease = WorkspaceLease(Rc::new(|| Ok(())));
                Ok(Ok(ServiceRef::new(ctx.publish(Rc::new(lease))?)?))
            })
        }),
    }
}
fn file_error(error: Error) -> ToolError {
    match error {
        Error::FileAccess { path, reason } => {
            ToolError::FileAccess { path, reason }
        }
        Error::Cancelled => ToolError::Cancelled,
        Error::InvalidArguments(message) => {
            ToolError::InvalidArguments(message)
        }
        Error::PermissionDenied(message) => {
            ToolError::PermissionDenied(message)
        }
        Error::Io(message) => ToolError::Io(message),
        other => ToolError::Protocol(other.to_string()),
    }
}
fn authorization(invocation: &Invocation) -> Authorization {
    let expected = invocation.clone();
    let consumed = Cell::new(false);
    Authorization(Rc::new(move |_, invocation| {
        // Actor已在锁后签发此单次执行许可；能力绑定精确身份及参数。
        let valid = !consumed.replace(true)
            && expected.execution == invocation.execution
            && expected.invocation == invocation.invocation
            && expected.name == invocation.name
            && expected.generation == invocation.generation
            && expected.arguments == invocation.arguments;
        Box::pin(async move {
            Ok(if valid {
                Ok(())
            } else {
                Err(ToolError::PermissionDenied(
                    "工具授权已消费或身份失配".into(),
                ))
            })
        })
    }))
}
pub(super) fn publish(
    application: &Application,
    managed: &CallContext,
    context: &ToolContext,
    invocation: &Invocation,
    failures: AccountingErrors,
) -> Result<Capabilities> {
    let sender = context.progress.clone();
    let progress = Progress(Rc::new(move |_, text| {
        let sender = sender.clone();
        Box::pin(async move {
            sender
                .send(text)
                .await
                .map_err(|_| composition_compat::Error::Closed)?;
            Ok(Ok(()))
        })
    }));
    let workspace = managed
        .publish(Rc::new(workspace(context)))
        .map_err(bridge)?;
    let authorization = managed
        .publish(Rc::new(authorization(invocation)))
        .map_err(bridge)?;
    let resources = managed
        .publish(Rc::new(accounting(application, context.run, failures)))
        .map_err(bridge)?;
    let progress = managed.publish(Rc::new(progress)).map_err(bridge)?;
    let signal = managed
        .publish(Rc::new(magumu_agent::Signal {
            stop: Default::default(),
            cancel: context.cancel.clone(),
        }))
        .map_err(bridge)?;
    Ok(Capabilities {
        workspace: ServiceRef::new(workspace).map_err(bridge)?,
        authorization: ServiceRef::new(authorization).map_err(bridge)?,
        resources: ServiceRef::new(resources).map_err(bridge)?,
        progress: ServiceRef::new(progress).map_err(bridge)?,
        control: magumu_agent::Control {
            signal: ServiceRef::new(signal).map_err(bridge)?,
        },
    })
}
