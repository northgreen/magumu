//! 独立双部署示例；相同消费者不检查实现位于内置还是 C ABI 模块
use composition_compat::{
    Error, ExportObject, Result, Value,
    portable::{CallContext, CallEffect, Callback},
};
use composition_dual_components::{
    Audit, AuditClient, Child, ChildClient, CounterClient, Deployment,
    DeploymentInputs, Echo, EchoClient, EchoInputs, GreeterInputs,
};
use composition_host::{Application, InstalledComponent};
use std::path::Path;

#[path = "dual_components/manifest.rs"]
mod manifest;

type Outcome = std::result::Result<(), Box<dyn std::error::Error>>;

fn inputs() -> DeploymentInputs {
    DeploymentInputs {
        greeter: GreeterInputs {
            prefix: "echo:".into(),
        },
        echo: EchoInputs {
            greeter_name: "greeter".into(),
            suffix: "!".into(),
            fail_initialize: false,
            fail_cleanup: false,
            with_child: true,
        },
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Outcome {
    let arguments = std::env::args().skip(1).collect::<Vec<_>>();
    tokio::task::LocalSet::new()
        .run_until(run(&arguments))
        .await
}
async fn run(arguments: &[String]) -> Outcome {
    match arguments {
        [command] if command == "builtin" => builtin().await,
        [command, path] if command == "ffi" => external(Path::new(path)).await,
        [command, library, output] if command == "manifest" => {
            manifest::write(Path::new(library), Path::new(output), inputs())
        }
        _ => Err(concat!(
            "用法：dual_components builtin | ffi LIBRARY | ",
            "manifest LIBRARY OUTPUT.json",
        )
        .into()),
    }
}

/// 内置入口静态安装共享业务，不使用原生加载 API
async fn builtin() -> Outcome {
    let app = Application::new();
    app.start().await?;
    let installed = app.install::<Deployment>(inputs()).await?;
    consume(&app).await?;
    finish(app, installed).await?;
    println!("builtin: Echo/Greeter、回调、对象、子图和回执验证通过");
    Ok(())
}

/// 外置仍使用现有 NativeLibrary 和 Application 的受管代码服务
#[cfg(feature = "native")]
async fn external(path: &Path) -> Outcome {
    use composition_compat::{
        ComponentValue, portable::factory::ComponentModule,
    };
    use composition_native::NativeLibrary;

    let path = path.canonicalize()?;
    // SAFETY: 用户显式指定可信原生库；稳定 ABI 不是执行沙箱
    let library = unsafe { NativeLibrary::open_versioned(path) }?;
    let app = Application::new();
    app.start().await?;
    let code = library.clone();
    app.provide(code.contract().clone(), move |owner, executor| {
        let code = code.clone();
        Box::pin(async move { code.object(&executor, owner) })
    })
    .await?;
    let name = ComponentModule::interface_id().key();
    let preparation =
        app.scope_root("module.prepare", vec![name.clone()]).await?;
    let object = preparation.require(&name).await?;
    let prepared = app
        .prepare_component_module(
            object,
            preparation.context(),
            inputs().into_value()?,
        )
        .await?;
    preparation.close().await?;
    let installed = app.install_prepared(prepared).await?;
    consume(&app).await?;
    finish(app, installed).await?;
    assert_eq!(library.live_instances(), 0);
    library.try_close().map_err(|_| "仍有原生代码租约")?;
    println!("ffi: 同一 EchoClient 验证通过，原生实例归零且已卸载");
    Ok(())
}
#[cfg(not(feature = "native"))]
async fn external(_: &Path) -> Outcome {
    Err(concat!(
        "ffi 模式需要 cargo run -p core --example dual_components ",
        "--features native -- ffi LIBRARY",
    )
    .into())
}

/// 不包含任何部署分支的消费者
async fn consume(app: &Application) -> Result<()> {
    let scope = app
        .scope_root(
            "dual.consumer",
            vec![
                Echo::interface_id().key(),
                Audit::interface_id().key(),
                Child::interface_id().key(),
            ],
        )
        .await?;
    let client = EchoClient::new(
        scope.require(&Echo::interface_id().key()).await?,
        scope.context(),
    )?;
    let audit = AuditClient::new(
        scope.require(&Audit::interface_id().key()).await?,
        scope.context(),
    )?;
    let child = ChildClient::new(
        scope.require(&Child::interface_id().key()).await?,
        scope.context(),
    )?;
    assert_eq!(audit.initialized().await?, 1);
    assert_eq!(child.label().await?, "host-owned");
    assert_eq!(
        client.greet("hello".into()).await?,
        ("echo:hello!".into(), u64::MAX)
    );
    assert_eq!(
        client.parallel().await?,
        ("echo:left".into(), "echo:right".into()),
    );
    callbacks(app, &scope, &client).await?;
    assert_eq!(client.reject().await?, Err("business rejection".into()));
    assert_eq!(
        client.failure().await,
        Err(Error::Script("explicit failure".into()))
    );
    assert_eq!(client.acquire().await?, 1);
    assert!(matches!(
        client.bad_output().await,
        Err(Error::ValueType(_))
    ));
    let reference = client.counter().await?;
    let counter = CounterClient::new(reference.object, scope.context())?;
    assert_eq!(counter.live().await?, 2);
    assert_eq!(audit.live().await?, 2);
    assert_eq!(client.delayed().await?, 1);
    assert!(audit.started().await?);
    scope.close().await?;
    assert!(client.greet("closed".into()).await.is_err());
    drop((client, audit, child, counter));
    verify_cleanup(app).await
}
async fn callbacks(
    app: &Application,
    scope: &composition_host::Scope,
    client: &EchoClient,
) -> Result<()> {
    let context =
        CallContext::local(scope.context(), scope.context(), app.executor());
    let callback = Callback::publish(&context, |_, value| {
        Box::pin(async move {
            Ok(CallEffect::read(Value::String(format!(
                "host:{}",
                value.string()?,
            ))))
        })
    })?;
    assert_eq!(client.relay(callback, "hello".into()).await?, "host:hello");
    let returned = client.callback().await?;
    let value: String = returned.call(&context, "hello".to_string()).await?;
    assert_eq!(value, "returned:hello");
    assert_eq!(client.own_callback().await?, "returned:self");
    Ok(())
}
async fn verify_cleanup(app: &Application) -> Result<()> {
    let scope = app
        .scope_root("dual.audit", vec![Audit::interface_id().key()])
        .await?;
    let audit = AuditClient::new(
        scope.require(&Audit::interface_id().key()).await?,
        scope.context(),
    )?;
    assert_eq!(audit.live().await?, 0);
    scope.close().await?;
    Ok(())
}
async fn finish(app: Application, installed: InstalledComponent) -> Result<()> {
    installed.retire().await?;
    drop(installed);
    app.shutdown().await?;
    assert_eq!(app.executor().live_endpoints(), 0);
    Ok(())
}

#[cfg(test)]
mod tests {
    #[tokio::test(flavor = "current_thread")]
    async fn builtin_uses_shared_consumer_and_cleans_resources() {
        tokio::task::LocalSet::new()
            .run_until(super::builtin())
            .await
            .unwrap();
    }
}
