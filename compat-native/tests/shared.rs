//! 固定宿主后晚编译同源组件；两种部署使用完全相同的业务客户端
use composition_compat::{
    CapabilityGrant, ComponentValue, Error, ExportObject, Value,
    portable::{CallContext, Callback, ServiceRef},
};
use composition_host::{Application, ComponentAssembly};
use composition_native::NativeLibrary;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
#[path = "fixtures/shared_component.rs"]
mod component;
#[path = "dynamic/fixture.rs"]
mod fixture;
#[path = "shared/product.rs"]
mod product;
use component::*;

fn inputs() -> GreeterInputs {
    GreeterInputs {
        greeter_name: "greeter".into(),
        suffix: "!".into(),
        fail_initialize: false,
        fail_cleanup: false,
        with_child: true,
    }
}
#[test]
fn same_component_runs_builtin_and_late_compiled_ffi() {
    let mut fixture = fixture::Fixture::new();
    let source = format!(
        "{}\n{}",
        include_str!("fixtures/shared_component.rs"),
        "fn module() -> composition_native::sdk::Module {\n\
        composition_native::sdk::Module::from_component::<Greeter>()\n\
        }\ncomposition_native::export_module!(module);"
    );
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap();
    let dependency = format!(
        "composition_dual_components={{path={:?}}}\n",
        root.join("dual-components"),
    );
    let (path, _) =
        fixture.build_with_dependencies("shared", &source, &dependency);
    let result = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "isolated_shared", "--ignored", "--nocapture"])
        .env("SHARED_MODULE", path)
        .env("TMPDIR", fixture.directory())
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
}
#[test]
#[ignore = "由固定宿主父进程提供模块路径并隔离Faulted代码"]
fn isolated_shared() {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(tokio::task::LocalSet::new().run_until(async {
            let path = std::env::var_os("SHARED_MODULE").unwrap();
            let library =
                unsafe { NativeLibrary::open_versioned(path) }.unwrap();
            for external in [false, true] {
                exercise(&library, external).await;
                initialization_failure(&library, external).await;
            }
            cleanup_fault(&library).await;
        }));
}
async fn setup() -> (Application, composition_host::InstalledComponent) {
    let app = Application::new();
    app.start().await.unwrap();
    let echo = app
        .install::<Echo>(EchoInputs {
            prefix: "echo:".into(),
        })
        .await
        .unwrap();
    (app, echo)
}
async fn prepared(
    app: &Application,
    library: &NativeLibrary,
    external: bool,
    inputs: GreeterInputs,
) -> composition_host::PreparedAssembly {
    if !external {
        return Greeter::prepare(inputs).unwrap();
    }
    let library = library.clone();
    app.provide(library.contract().clone(), move |owner, executor| {
        let library = library.clone();
        Box::pin(async move { library.object(&executor, owner) })
    })
    .await
    .unwrap();
    let name =
        composition_compat::portable::factory::ComponentModule::interface_id()
            .key();
    let scope = app
        .scope_root("module-prepare", vec![name.clone()])
        .await
        .unwrap();
    let object = scope.require(&name).await.unwrap();
    let prepared = app
        .prepare_component_module(
            object,
            scope.context(),
            inputs.into_value().unwrap(),
        )
        .await
        .unwrap();
    scope.close().await.unwrap();
    prepared
}
async fn echo_client(
    app: &Application,
) -> (composition_host::Scope, EchoClient) {
    let scope = app
        .scope_root("echo-observer", vec![Echo::interface_id().key()])
        .await
        .unwrap();
    let client = EchoClient::new(
        scope.require(&Echo::interface_id().key()).await.unwrap(),
        scope.context(),
    )
    .unwrap();
    (scope, client)
}
async fn exercise(library: &NativeLibrary, external: bool) {
    let (app, echo) = setup().await;
    let (observer, echo_client) = echo_client(&app).await;
    let prepared = prepared(&app, library, external, inputs()).await;
    assert_eq!(
        echo_client.live().await.unwrap(),
        0,
        "prepare不能初始化业务"
    );
    assert_eq!(prepared.dependencies().len(), 1, "两个inject复用一个声明");
    let expected = Greeter::contract().fingerprint().unwrap();
    assert_eq!(prepared.contracts()[0].fingerprint().unwrap(), expected);
    let installed = app.install_prepared(prepared).await.unwrap();
    assert_eq!(echo_client.live().await.unwrap(), 1);
    assert_eq!(echo_client.initializing().await.unwrap(), 1);
    let mut duplicate = inputs();
    duplicate.with_child = false;
    assert!(matches!(
        app.install::<Greeter>(duplicate).await,
        Err(Error::Core(composition_core::Error::ProviderConflict(_)))
    ));
    assert_eq!(
        echo_client.live().await.unwrap(),
        1,
        "重复提供者拒绝不能执行第二次初始化"
    );
    let names = vec![
        Greeter::interface_id().key(),
        Audit::interface_id().key(),
        Child::interface_id().key(),
    ];
    let scope = app.scope_root("consumer", names).await.unwrap();
    let object = scope.require(&Greeter::interface_id().key()).await.unwrap();
    let business_owner = app
        .provider(&Greeter::interface_id().key())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(object.owner_identity(), business_owner);
    assert_eq!(
        app.provider(&Audit::interface_id().key()).await.unwrap(),
        Some(business_owner)
    );
    let client = GreeterClient::new(object.clone(), scope.context()).unwrap();
    let audit = AuditClient::new(
        scope.require(&Audit::interface_id().key()).await.unwrap(),
        scope.context(),
    )
    .unwrap();
    let child = ChildClient::new(
        scope.require(&Child::interface_id().key()).await.unwrap(),
        scope.context(),
    )
    .unwrap();
    assert_eq!(child.label().await.unwrap(), "host-owned");
    assert_eq!(audit.initialized().await.unwrap(), 1);
    assert_eq!(
        client.greet("hello".into()).await.unwrap(),
        ("echo:hello!".into(), u64::MAX)
    );
    let evaluations = client.evaluations().await.unwrap();
    assert!(evaluations >= 1);
    assert_eq!(client.acquire().await.unwrap(), 1);
    assert!(matches!(
        client.bad_output().await,
        Err(Error::ValueType(_))
    ));
    assert_eq!(audit.live().await.unwrap(), 2, "输出失败仍有资源等待回执");
    assert_eq!(
        client.reject().await.unwrap(),
        Err("business rejection".into())
    );
    assert_eq!(
        client.failure().await,
        Err(Error::Script("explicit failure".into())),
        "deployment external={external}"
    );
    assert_eq!(client.own_callback().await.unwrap(), "returned:self");
    assert_eq!(
        client.parallel().await.unwrap(),
        ("echo:left".into(), "echo:right".into())
    );
    callbacks(&app, &scope, &client).await;
    revoke(&app, &scope).await;
    let reference: ServiceRef<Counter> = client.counter().await.unwrap();
    let Value::Object(counter_object) = reference.object.clone().into_value()
    else {
        panic!("宿主必须把外部能力恢复为真实Object");
    };
    assert_eq!(counter_object.owner_identity(), business_owner);
    let code_owner = if external {
        use composition_compat::portable::factory::ComponentModule;
        let identity = ComponentModule::interface_id();
        app.provider(&identity.key()).await.unwrap().unwrap()
    } else {
        business_owner
    };
    assert!(counter_object.originates_from(&app.runtime(), code_owner));
    let counter =
        CounterClient::new(reference.object, scope.context()).unwrap();
    assert_eq!(counter.live().await.unwrap(), 2);
    let denied = app.scope_root("no-authority", vec![]).await.unwrap();
    let denied_client =
        GreeterClient::new(object.clone(), denied.context()).unwrap();
    // 显式句柄是委托，不能把未声明目录查询当作已授予能力
    assert!(denied.require(&Echo::interface_id().key()).await.is_err());
    denied.close().await.unwrap();
    assert!(denied_client.greet("stale".into()).await.is_err());
    cancel_observation(&client, &audit).await;
    scope.close().await.unwrap();
    let scope2 = app
        .scope_root("audit-after-cleanup", vec![Audit::interface_id().key()])
        .await
        .unwrap();
    let clean = AuditClient::new(
        scope2.require(&Audit::interface_id().key()).await.unwrap(),
        scope2.context(),
    )
    .unwrap();
    assert_eq!(clean.live().await.unwrap(), 0, "包括转换失败回执都必须执行");
    assert!(client.greet("old".into()).await.is_err());
    drop((
        client,
        audit,
        counter,
        counter_object,
        child,
        clean,
        denied_client,
        object,
    ));
    scope2.close().await.unwrap();
    // 同一冻结工厂重新激活，不能再次计算动态依赖表达式
    echo.retire().await.unwrap();
    app.install::<Echo>(EchoInputs {
        prefix: "replacement:".into(),
    })
    .await
    .unwrap();
    app.runtime().settle().await.unwrap();
    let rebound = app
        .scope_root("rebound", vec![Greeter::interface_id().key()])
        .await
        .unwrap();
    let rebound_client = GreeterClient::new(
        rebound
            .require(&Greeter::interface_id().key())
            .await
            .unwrap(),
        rebound.context(),
    )
    .unwrap();
    assert_eq!(
        rebound_client.greet("hello".into()).await.unwrap().0,
        "replacement:hello!"
    );
    assert_eq!(rebound_client.evaluations().await.unwrap(), evaluations);
    rebound.close().await.unwrap();
    drop(rebound_client);
    observer.close().await.unwrap();
    installed.retire().await.unwrap();
    drop((echo_client, installed, echo));
    app.shutdown().await.unwrap();
    assert_eq!(app.executor().live_endpoints(), 0);
    assert_eq!(library.live_instances(), 0);
}
async fn cancel_observation(client: &GreeterClient, audit: &AuditClient) {
    let pending = client.delayed();
    tokio::pin!(pending);
    let started = async {
        loop {
            if audit.started().await.unwrap() {
                break;
            }
            tokio::task::yield_now().await;
        }
    };
    tokio::select! {
        result = &mut pending => {
            panic!("调用在取消观察前过早完成: {result:?}")
        }
        _ = started => {}
    }
    // 丢弃观察future不取消core已接受操作；随后close须等待结果并执行逆操作
}
async fn revoke(app: &Application, scope: &composition_host::Scope) {
    let live = Arc::new(AtomicBool::new(true));
    let marker = live.clone();
    let grant = CapabilityGrant::checked(move || {
        if marker.load(Ordering::Acquire) {
            Ok(())
        } else {
            Err(Error::CapabilityRevoked)
        }
    })
    .unwrap();
    let caller = scope
        .context()
        .with_interfaces(app.interfaces().guarded(grant).unwrap());
    let object = caller
        .require_object(&Greeter::interface_id().key())
        .await
        .unwrap();
    let client = GreeterClient::new(object, caller).unwrap();
    let nested = client.counter().await.unwrap();
    let nested = CounterClient::new(nested.object, scope.context()).unwrap();
    live.store(false, Ordering::Release);
    assert_eq!(
        client.greet("denied".into()).await,
        Err(Error::CapabilityRevoked)
    );
    assert_eq!(nested.live().await, Err(Error::CapabilityRevoked));
}
async fn callbacks(
    app: &Application,
    scope: &composition_host::Scope,
    client: &GreeterClient,
) {
    let context =
        CallContext::local(scope.context(), scope.context(), app.executor());
    let callback = Callback::publish(&context, |_, value| {
        Box::pin(async move {
            Ok(composition_compat::portable::CallEffect::read(
                Value::String(format!("callback:{}", value.string()?)),
            ))
        })
    })
    .unwrap();
    assert_eq!(
        client.relay(callback, "hello".into()).await.unwrap(),
        "callback:hello"
    );
    let returned = client.callback().await.unwrap();
    let output: String =
        returned.call(&context, "hello".to_string()).await.unwrap();
    assert_eq!(output, "returned:hello");
}
async fn initialization_failure(library: &NativeLibrary, external: bool) {
    let (app, _) = setup().await;
    let (observer, echo_client) = echo_client(&app).await;
    let mut input = inputs();
    input.fail_initialize = true;
    let prepared = prepared(&app, library, external, input).await;
    assert!(app.install_prepared(prepared).await.is_err());
    assert_eq!(
        echo_client.live().await.unwrap(),
        0,
        "初始化失败回收依赖调用回执"
    );
    assert_eq!(
        echo_client.initializing().await.unwrap(),
        0,
        "初始化错误结果仍须携带并执行自己的逆操作"
    );
    observer.close().await.unwrap();
    drop(echo_client);
    app.shutdown().await.unwrap();
    assert_eq!(app.executor().live_endpoints(), 0);
    assert_eq!(library.live_instances(), 0);
}
async fn cleanup_fault(library: &NativeLibrary) {
    let (app, _) = setup().await;
    let mut input = inputs();
    input.fail_cleanup = true;
    let prepared = prepared(&app, library, true, input).await;
    app.install_prepared(prepared).await.unwrap();
    let scope = app
        .scope_root("fault-consumer", vec![Greeter::interface_id().key()])
        .await
        .unwrap();
    let client = GreeterClient::new(
        scope.require(&Greeter::interface_id().key()).await.unwrap(),
        scope.context(),
    )
    .unwrap();
    client.acquire().await.unwrap();
    assert!(scope.close().await.is_err());
    let snapshot = app.status().await.unwrap();
    assert!(
        snapshot
            .fibers
            .iter()
            .any(|fiber| fiber.state == composition_core::FiberState::Faulted)
    );
    assert!(library.live_instances() > 0);
    assert!(library.clone().try_close().is_err(), "失败清理必须保留代码");
    // 仅进程退出回收Faulted，不清空SDK回执或应用图来制造成功
    drop(client);
}
