//! 宿主不链接Lua，运行后才构建语言模块；编译工厂与发现入口生命周期分离
use composition_compat::{Definition, Effect, Interfaces, Loader, Value, language};
use composition_core::View;
use composition_host::{Application, Service};
use composition_native::NativeLibrary;
async fn backend(app: &Application, library: &NativeLibrary) -> Service {
    let scope = app.scope("test.language-generation", vec![]).await.unwrap();
    let object = library.object(&app.executor(), scope.context()).unwrap();
    let object = composition_host::language::retain(scope, app.executor(), object).unwrap();
    app.provide(language::contract("lua", 2), move |owner, executor| {
        let object = object.clone();
        Box::pin(async move { composition_host::language::discovery(&executor, owner, object) })
    })
    .await
    .unwrap()
}
fn library() -> NativeLibrary {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap();
    let status = std::process::Command::new("cargo")
        .args(["build", "-p", "composition_language_lua"])
        .current_dir(root)
        .status()
        .unwrap();
    assert!(status.success());
    let path = root.join("target/debug").join(format!(
        "{}composition_language_lua{}",
        std::env::consts::DLL_PREFIX,
        std::env::consts::DLL_SUFFIX
    ));
    unsafe { NativeLibrary::open_versioned(path) }.unwrap()
}
fn request(source: &str) -> language::Prepare {
    language::Prepare {
        name: "unknown.lua".into(),
        source: source.into(),
        options: composition_compat::Data::Map(Default::default()),
        limits: language::Limits {
            no_stdout: true,
            ..Default::default()
        },
    }
}
async fn call(app: &Application, interfaces: &Interfaces, input: &str) -> String {
    let loader = Loader::new(app.executor(), interfaces.clone());
    let (tx, rx) = tokio::sync::oneshot::channel();
    let tx = std::rc::Rc::new(std::cell::RefCell::new(Some(tx)));
    let input = input.to_owned();
    let consumer = loader
        .native(
            Definition {
                name: "consumer".into(),
                backend: "native".into(),
                source: String::new(),
                inject: vec!["test.language/v1".into()],
                provide: vec![],
            },
            move |ctx, _| {
                let (tx, input) = (tx.clone(), input.clone());
                Box::pin(async move {
                    let output = ctx.call("test.language/v1", Value::String(input)).await?;
                    if let Some(tx) = tx.borrow_mut().take() {
                        let _ = tx.send(output);
                    }
                    Ok(Effect::read(Value::Null))
                })
            },
        )
        .unwrap();
    let id = app.mount(consumer, View::default()).await.unwrap();
    let Value::String(value) = rx.await.unwrap() else {
        panic!("string expected")
    };
    app.retire(id).await.unwrap();
    value
}
#[tokio::test]
async fn fixed_non_lua_host_loads_runtime_and_old_factories_survive_discovery_replacement() {
    tokio::task::LocalSet::new()
        .run_until(check_runtime())
        .await;
}
async fn check_runtime() {
    #[cfg(target_os = "linux")]
    let mappings_before = module_mappings();
    use sha2::{Digest, Sha256};
    let exe = std::env::current_exe().unwrap();
    let before = Sha256::digest(std::fs::read(&exe).unwrap());
    let app = Application::new();
    app.start().await.unwrap();
    assert!(
        app.prepare_language("lua", 2, request("return function()end"))
            .await
            .is_err()
    );
    let code = library();
    let service = backend(&app, &code).await;
    assert!(
        app.prepare_language("lua", 2, request("return function("))
            .await
            .is_err(),
        "语法错误在prepare阶段拒绝"
    );
    let mut unsupported = request("return function()end");
    unsupported.options = composition_compat::Data::Map(std::collections::BTreeMap::from([(
        "unknown".into(),
        composition_compat::Data::Bool(true),
    )]));
    assert!(
        app.prepare_language("lua", 2, unsupported).await.is_err(),
        "未知语言选项拒绝"
    );
    let no_execution = app
        .prepare_language(
            "lua",
            2,
            request("error('top-level only runs at activation');return function()end"),
        )
        .await
        .unwrap();
    drop(no_execution);
    let old_lookup = app
        .scope("retain.lookup", vec![language::identity("lua", 2).key()])
        .await
        .unwrap();
    let old_backend = old_lookup
        .require(&language::identity("lua", 2).key())
        .await
        .unwrap();
    old_lookup.close().await.unwrap();
    let source = "return function(ctx)
        local count=0
        ctx:provide('test.language/v1',function(input,caller)
            count=count+1
            return 'lua:'..input..':'..count
        end)
    end";
    let compiled = app
        .prepare_language("lua", 2, request(source))
        .await
        .unwrap();
    let interfaces = Interfaces::default();
    interfaces.declare("test.language/v1").unwrap();
    let definition = Definition {
        name: "script".into(),
        backend: "lua".into(),
        source: String::new(),
        inject: vec![],
        provide: vec!["test.language/v1".into()],
    };
    let component = compiled
        .component(&app, definition.clone(), interfaces.clone())
        .unwrap();
    let id = app.mount(component, View::default()).await.unwrap();
    assert_eq!(call(&app, &interfaces, "before").await, "lua:before:1");
    app.retire(service.component).await.unwrap();
    assert!(
        app.prepare_language("lua", 2, request(source))
            .await
            .is_err()
    );
    let scope = app.scope("stale.lookup", vec![]).await.unwrap();
    assert!(scope.call(&old_backend, "describe", vec![]).await.is_err());
    scope.close().await.unwrap();
    drop(old_backend);
    assert_eq!(
        call(&app, &interfaces, "offline").await,
        "lua:offline:2",
        "入口退役不能重新激活或停止既有实例"
    );
    assert!(
        code.clone().try_close().is_err(),
        "编译工厂与活动实例仍持有旧库"
    );
    let new_service = backend(&app, &code).await;
    assert_ne!(new_service.component, service.component);
    assert_eq!(
        call(&app, &interfaces, "replaced").await,
        "lua:replaced:3",
        "更换语言提供者不能重置脚本状态"
    );
    let fresh = app
        .prepare_language("lua", 2, request(source))
        .await
        .unwrap();
    drop(fresh);
    app.retire(id).await.unwrap();
    let second = compiled
        .component(
            &app,
            Definition {
                name: "second".into(),
                ..definition
            },
            interfaces.clone(),
        )
        .unwrap();
    let second = app.mount(second, View::default()).await.unwrap();
    assert_eq!(call(&app, &interfaces, "fresh").await, "lua:fresh:1");
    app.retire(second).await.unwrap();
    app.retire(new_service.component).await.unwrap();
    drop(compiled);
    app.shutdown().await.unwrap();
    assert_eq!(app.executor().live_endpoints(), 0);
    assert_eq!(
        code.live_instances(),
        0,
        "正常退出不能遗留语言实例或代码租约"
    );
    assert_eq!(before, Sha256::digest(std::fs::read(exe).unwrap()));
    drop(code);
    // 线程仍然活着：释放最后租约后必须真实卸载，不能等TLS析构到进程退出。
    #[cfg(target_os = "linux")]
    assert_eq!(module_mappings(), mappings_before);
}

#[cfg(target_os = "linux")]
fn module_mappings() -> Vec<String> {
    std::fs::read_to_string("/proc/self/maps")
        .unwrap()
        .lines()
        .filter(|line| line.contains("composition-module-"))
        .map(str::to_owned)
        .collect()
}
