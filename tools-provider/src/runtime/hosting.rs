//! app唯一附件实例与语言后端的工具工厂。
use super::{AttachmentStore, Directory, Registration};
use crate::capabilities::Executor;
use crate::hosting::{Binding, Factory, Lifetime, LspSession, ServerConfig};
use crate::resources::Accounting;
use crate::{Error, Result, ToolSpec};
use composition_compat::portable::{CallContext, ServiceRef};
use composition_host::Application;
use std::{path::PathBuf, rc::Rc};

type Managed<T> = composition_compat::Result<Result<T>>;

mod lsp_cleanup;

/// app在已有受管组件中发布工厂，并传入同一个附件存储实例。
pub fn factory(
    application: Application,
    store: AttachmentStore,
) -> Result<Factory> {
    let directory = Directory::default();
    let root = store.root().to_owned();
    let registrations =
        Rc::new(directory.builtins_with_compute(store, application.compute())?);
    Ok(Factory {
        builtin: Rc::new(move |ctx, (name, expected)| {
            Box::pin(builtin(
                ctx,
                directory.clone(),
                registrations.clone(),
                root.clone(),
                name,
                expected,
            ))
        }),
        lua: Rc::new(move |ctx, (spec, source)| {
            Box::pin(lua(ctx, application.clone(), spec, source))
        }),
        lsp: Rc::new(move |ctx, (servers, trusted, accounting)| {
            Box::pin(lsp(ctx, servers, trusted, accounting))
        }),
    })
}
async fn builtin(
    ctx: CallContext,
    directory: Directory,
    registrations: Rc<Vec<Registration>>,
    root: PathBuf,
    name: String,
    expected: composition_compat::path::PathValue,
) -> Managed<Binding> {
    let expected: PathBuf = expected.try_into()?;
    if expected != root {
        return Ok(Err(Error::Configuration(
            "工具附件根与app唯一存储失配".into(),
        )));
    }
    let Some(spec) = directory
        .snapshot()
        .into_iter()
        .find(|spec| spec.name == name)
    else {
        return Ok(Err(Error::ToolUnavailable(name)));
    };
    Ok(Ok(binding(&ctx, directory, spec, registrations)?))
}
async fn lua(
    ctx: CallContext,
    application: Application,
    spec: ToolSpec,
    source: String,
) -> Managed<Binding> {
    let directory = Directory::default();
    let lua =
        super::lua::LuaTools::in_application(application, directory.clone());
    let registration = match lua.register(spec, source).await {
        Ok(registration) => registration,
        Err(error) => return Ok(Err(error)),
    };
    let spec = directory
        .snapshot()
        .into_iter()
        .next()
        .expect("刚登记的Lua工具");
    Ok(Ok(binding(
        &ctx,
        directory,
        spec,
        Rc::new(vec![registration]),
    )?))
}
async fn lsp(
    ctx: CallContext,
    servers: Vec<ServerConfig>,
    trusted: bool,
    accounting: ServiceRef<Accounting>,
) -> Managed<LspSession> {
    let servers = match servers
        .into_iter()
        .map(TryInto::try_into)
        .collect::<Result<Vec<_>>>()
    {
        Ok(servers) => servers,
        Err(error) => return Ok(Err(error)),
    };
    let directory = Directory::default();
    let runtime = match super::lsp::install(
        &directory,
        crate::lsp::Settings { servers },
        trusted,
        accounting,
    ) {
        Ok(runtime) => Rc::new(runtime),
        Err(error) => return Ok(Err(error)),
    };
    // 工具尚未启动进程；先让原调用Scope接管回执，再发布会话能力。
    lsp_cleanup::register(&ctx, runtime.clone()).await?;
    let bindings = directory
        .snapshot()
        .into_iter()
        .map(|spec| lsp_binding(&ctx, &directory, spec, runtime.clone()))
        .collect::<composition_compat::Result<Vec<_>>>()?;
    let lifetime = Lifetime(Rc::new(move |ctx, ()| {
        let runtime = runtime.clone();
        Box::pin(async move { runtime.close(ctx).await })
    }));
    Ok(Ok(LspSession {
        bindings,
        lifetime: ServiceRef::new(ctx.publish(Rc::new(lifetime))?)?,
    }))
}
fn lsp_binding(
    ctx: &CallContext,
    directory: &Directory,
    spec: ToolSpec,
    runtime: Rc<super::lsp::Runtime>,
) -> composition_compat::Result<Binding> {
    let executor = directory.executor();
    let executor = Executor(Rc::new(move |ctx, args| {
        let keep_alive = runtime.clone();
        let operation = (executor.0)(ctx, args);
        Box::pin(async move {
            let result = operation.await;
            drop(keep_alive);
            result
        })
    }));
    Ok(Binding {
        spec,
        executor: ServiceRef::new(ctx.publish(Rc::new(executor))?)?,
    })
}
fn binding(
    ctx: &CallContext,
    directory: Directory,
    spec: ToolSpec,
    registrations: Rc<Vec<Registration>>,
) -> composition_compat::Result<Binding> {
    let executor = directory.executor();
    let executor = Executor(Rc::new(move |ctx, args| {
        let keep_alive = registrations.clone();
        let operation = (executor.0)(ctx, args);
        Box::pin(async move {
            let result = operation.await;
            drop(keep_alive);
            result
        })
    }));
    Ok(Binding {
        spec,
        executor: ServiceRef::new(ctx.publish(Rc::new(executor))?)?,
    })
}
