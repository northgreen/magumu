//! 固定产品测试宿主后晚编译同源工厂，再通过真实清单和Manager替换。
use super::*;
use composition_compat::{ExportObject, portable::assembly::PortableAssembly};

#[path = "../../test-support/native_component.rs"]
mod component;
#[path = "../../../compat-native/tests/dynamic/fixture.rs"]
mod fixture;
#[path = "../../tests/fixtures/dual_observer.rs"]
mod observer;

#[test]
fn formal_native_subtree_releases_replaced_code_without_shutdown() {
    let mut fixture = fixture::Fixture::new();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let dependency = format!(
        "composition_dual_components={{path={:?}}}",
        root.join("dual-components"),
    );
    let source = include_str!("../../../dual-components-module/src/lib.rs");
    let (library, _) = fixture.build_with_dependencies("formal", source, &dependency);
    let source = format!(
        "{}\nfn module() -> composition_native::sdk::Module {{\n\
         composition_native::sdk::Module::from_component::<Observer>() }}\n\
         composition_native::export_module!(module);",
        include_str!("../../tests/fixtures/dual_observer.rs").replace("//!", "//"),
    );
    let dependencies = format!("{dependency}\nserde_json=\"1\"");
    let (consumer, _) = fixture.build_with_dependencies("formal_consumer", &source, &dependencies);
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(tokio::task::LocalSet::new().run_until(formal(
            library,
            consumer,
            fixture.directory(),
        )));
}

async fn formal(library: PathBuf, consumer: PathBuf, directory: &Path) {
    use composition_dual_components::{
        Deployment, DeploymentInputs, EchoClient, EchoInputs, GreeterInputs,
    };
    let app = Application::new();
    app.start().await.unwrap();
    let manager = Manager::install(app.clone(), Tools::default())
        .await
        .unwrap();
    for prefix in ["First:", "Second:"] {
        let prepared = Deployment::prepare_portable(DeploymentInputs {
            greeter: GreeterInputs {
                prefix: prefix.into(),
            },
            echo: EchoInputs {
                greeter_name: "greeter".into(),
                suffix: "!".into(),
                fail_initialize: false,
                fail_cleanup: false,
                with_child: true,
            },
        })
        .unwrap();
        let config = ComponentConfig {
            name: "formal".into(),
            backend: ComponentBackend::Native,
            backend_version: 1,
            backend_options: serde_json::json!({}),
            limits: Default::default(),
            path: library.clone(),
            target: ComponentTarget::Assembly {
                definition: Box::new(prepared.definition().clone()),
                inputs: prepared.inputs().clone(),
                ui: false,
            },
            requires: vec![],
            entry: None,
        };
        manager.load(config.clone(), None).await.unwrap();
        let filename = if prefix == "First:" {
            "first.jsonl"
        } else {
            "second.jsonl"
        };
        let output = directory.join(filename);
        let prepared = observer::Observer::prepare_portable(observer::ObserverInputs {
            path: output.display().to_string(),
        })
        .unwrap();
        let observer = ComponentConfig {
            name: "formal-consumer".into(),
            path: consumer.clone(),
            target: ComponentTarget::Assembly {
                definition: Box::new(prepared.definition().clone()),
                inputs: prepared.inputs().clone(),
                ui: false,
            },
            ..config
        };
        manager.load(observer, None).await.unwrap();
        manager.unload("formal-consumer").await.unwrap();
        let scope = app
            .scope_root("formal.consume", vec!["dual.echo/v1".into()])
            .await
            .unwrap();
        let client = EchoClient::new(
            scope.require("dual.echo/v1").await.unwrap(),
            scope.context(),
        )
        .unwrap();
        assert_eq!(
            client.greet("PTY".into()).await.unwrap().0,
            format!("{prefix}PTY!")
        );
        drop(client);
        scope.close().await.unwrap();
    }
    manager.unload("formal").await.unwrap();
    let result = tokio::time::timeout(std::time::Duration::from_secs(3), async {
        while !manager.list().await.unwrap().retained_code.is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await;
    assert!(result.is_ok(), "{:?}", app.status().await.unwrap());
    app.shutdown().await.unwrap();
    assert_eq!(app.executor().live_endpoints(), 0);
}

#[test]
fn native_manager_component_module_lifecycle() {
    let mut fixture = fixture::Fixture::new();
    let source = format!(
        "{}\n{}",
        include_str!("../../test-support/native_component.rs"),
        "fn module() -> composition_native::sdk::Module {\n\
         composition_native::sdk::Module::from_component::<Panel>()\n\
         }\ncomposition_native::export_module!(module);"
    );
    let (library, _) = fixture.build("manager_component", &source);
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(tokio::task::LocalSet::new().run_until(exercise(library, fixture.directory())));
}

fn config(library: &Path, input: &str) -> ComponentConfig {
    let prepared = component::Panel::prepare_portable(input.into()).unwrap();
    ComponentConfig {
        name: "native-panel".into(),
        backend: ComponentBackend::Native,
        backend_version: 1,
        backend_options: serde_json::json!({}),
        limits: Default::default(),
        path: library.into(),
        target: ComponentTarget::Assembly {
            definition: Box::new(prepared.definition().clone()),
            inputs: Wire::String(input.into()),
            ui: false,
        },
        requires: vec![],
        entry: None,
    }
}

async fn get(object: &Object, caller: &GuestContext) -> String {
    match object.invoke(caller, "get", vec![]).await.unwrap() {
        Wire::String(text) => text,
        other => panic!("unexpected output {other:?}"),
    }
}

async fn exercise(library: PathBuf, directory: &Path) {
    // 准备：产品Manager不直接安装fixture业务，依赖使用真实Lua服务。
    let app = Application::new();
    app.start().await.unwrap();
    test_language::install(&app).await;
    let manager = Manager::install(app.clone(), Tools::default())
        .await
        .unwrap();
    let path = directory.join("component.json");
    let original = config(&library, "one");
    std::fs::write(&path, serde_json::to_vec(&original).unwrap()).unwrap();
    let missing = manager.load_file(&path).await.unwrap_err();
    assert!(matches!(missing, Error::ToolUnavailable(_)), "{missing}");
    assert!(!manager.is_loaded("native-panel"));

    let echo = ComponentConfig {
        name: "lua-echo".into(),
        backend: ComponentBackend::Lua,
        backend_version: 2,
        backend_options: serde_json::json!({}),
        limits: Default::default(),
        path: directory.join("echo.lua"),
        target: ComponentTarget::Service {
            interface: component::Echo::interface_id().key(),
            contract: Some(component::Echo::contract()),
            ui: false,
        },
        requires: vec![],
        entry: None,
    };
    std::fs::write(
        &echo.path,
        "return function(ctx)\nlocal live = 0\n\
         return ctx:object(ctx:describe('manager_native.echo/v1'), {\n\
         echo=function(args) return 'echo:' .. args[1] end,\n\
         enter=function() live = live + 1 end,\n\
         leave=function() live = live - 1 end,\n\
         live=function() return live end\n\
         })\nend",
    )
    .unwrap();
    manager.load(echo, None).await.unwrap();
    let echo_scope = app
        .scope_root("echo-observer", vec![component::Echo::interface_id().key()])
        .await
        .unwrap();
    let echo = component::EchoClient::new(
        echo_scope
            .require(&component::Echo::interface_id().key())
            .await
            .unwrap(),
        echo_scope.context(),
    )
    .unwrap();
    let prepared = loading::prepare(
        &app,
        &manager.graph_authority,
        config(&library, "one"),
        None,
        Vec::new(),
    )
    .await
    .unwrap();
    assert_eq!(echo.live().await.unwrap(), 0, "prepare不能初始化业务");
    drop(prepared);
    manager.load_file(&path).await.unwrap();
    assert_eq!(echo.live().await.unwrap(), 2);
    let scope = app
        .scope_root(
            "native-reader",
            vec![
                "manager_native.panel/v1".into(),
                "manager_native.child/v1".into(),
            ],
        )
        .await
        .unwrap();
    let old = scope.require("manager_native.panel/v1").await.unwrap();
    let child = scope.require("manager_native.child/v1").await.unwrap();
    assert_eq!(get(&old, &scope.context()).await, "echo:one");
    assert_eq!(get(&child, &scope.context()).await, "echo:child:one");
    let first = app
        .provider("manager_native.panel/v1")
        .await
        .unwrap()
        .unwrap();
    let child_id = app
        .provider("manager_native.child/v1")
        .await
        .unwrap()
        .unwrap();
    let snapshot = app.status().await.unwrap();
    assert_eq!(
        snapshot.get(child_id.fiber).unwrap().parent,
        Some(first.fiber)
    );

    // 失败候选、隐藏宿主控制依赖及伪造声明必须保持旧代次和真实服务。
    let failed = config(&library, "fail");
    assert!(manager.load(failed, None).await.is_err());
    assert_eq!(echo.live().await.unwrap(), 2, "初始化失败回收自身逆操作");
    assert_eq!(
        app.provider("manager_native.panel/v1").await.unwrap(),
        Some(first)
    );
    assert_eq!(get(&old, &scope.context()).await, "echo:one");
    let child_failed = config(&library, "fail-child");
    assert!(manager.load(child_failed, None).await.is_err());
    assert_eq!(
        app.provider("manager_native.panel/v1").await.unwrap(),
        Some(first)
    );
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        while echo.live().await.unwrap() != 2 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let mut denied = original.clone();
    if let ComponentTarget::Assembly { definition, .. } = &mut denied.target {
        definition.requires = vec![service::ManagerService::contract()];
    }
    assert!(matches!(
        manager.load(denied, None).await,
        Err(Error::Configuration(_))
    ));
    let mut mismatched = original;
    if let ComponentTarget::Assembly { definition, .. } = &mut mismatched.target {
        definition.children.clear();
    }
    assert!(manager.load(mismatched, None).await.is_err());
    let mut changed_input = config(&library, "one");
    if let ComponentTarget::Assembly { definition, .. } = &mut changed_input.target {
        definition.children[0].inputs = Wire::String("child:other".into());
    }
    assert!(manager.load(changed_input, None).await.is_err());
    assert_eq!(
        app.provider("manager_native.panel/v1").await.unwrap(),
        Some(first)
    );

    // 同路径清单重载真实工厂；旧对象不能转发至新业务代次。
    let replacement = config(&library, "two");
    std::fs::write(&path, serde_json::to_vec(&replacement).unwrap()).unwrap();
    manager.reload("native-panel").await.unwrap();
    let current = app
        .provider("manager_native.panel/v1")
        .await
        .unwrap()
        .unwrap();
    assert_ne!(first, current);
    let fresh = app
        .scope_root(
            "new-generation-reader",
            vec!["manager_native.panel/v1".into()],
        )
        .await
        .unwrap();
    assert!(matches!(
        old.invoke(&fresh.context(), "get", vec![]).await,
        Err(composition_compat::Error::Core(
            composition_core::Error::StaleActivation
        ))
    ));
    let new = fresh.require("manager_native.panel/v1").await.unwrap();
    assert_eq!(get(&new, &fresh.context()).await, "echo:two");
    drop((new, old, child));
    fresh.close().await.unwrap();
    scope.close().await.unwrap();
    manager.unload("native-panel").await.unwrap();
    assert_eq!(echo.live().await.unwrap(), 0);
    // 父子服务来自同一原生实例；内部依赖不能让宿主能力表自持有Session。
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        while !manager.list().await.unwrap().retained_code.is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    drop(echo);
    echo_scope.close().await.unwrap();
    manager.unload("lua-echo").await.unwrap();
    app.shutdown().await.unwrap();
    assert_eq!(app.executor().live_endpoints(), 0);
}
