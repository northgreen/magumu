//! 固定产品测试宿主后晚编译同源工厂，再通过真实清单和Manager替换。
use super::*;
use composition_compat::{ExportObject, portable::assembly::PortableAssembly};

#[path = "../../test-support/native_component.rs"]
mod component;
use super::native_fixture as fixture;
#[path = "../../tests/fixtures/dual_observer.rs"]
mod observer;
#[path = "native_revocation_tests.rs"]
mod revocation;

#[test]
fn formal_native_subtree_releases_replaced_code_without_shutdown() {
    let mut fixture = fixture::Fixture::new();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let dependency = format!(
        "composition_dual_components={{path={:?}}}",
        root.join("dual-components"),
    );
    let source = include_str!("../../../dual-components-module/src/lib.rs");
    let (library, _) =
        fixture.build_with_dependencies("formal", source, &dependency);
    let source = format!(
        "{}\nfn module() -> composition_native::sdk::Module {{\n\
         composition_native::sdk::Module::from_component::<Observer>() }}\n\
         composition_native::export_module!(module);",
        include_str!("../../tests/fixtures/dual_observer.rs")
            .replace("//!", "//"),
    );
    let dependencies = format!("{dependency}\nserde_json=\"1\"");
    let (consumer, _) = fixture.build_with_dependencies(
        "formal_consumer",
        &source,
        &dependencies,
    );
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
    use composition_dual_components::EchoClient;
    let app = Application::new();
    app.start().await.unwrap();
    let manager = Manager::install(app.clone(), Tools::default())
        .await
        .unwrap();
    let mut previous_code = None;
    #[cfg(target_os = "linux")]
    let mut previous_images = std::collections::BTreeSet::new();
    for prefix in ["First:", "Second:"] {
        let config = formal_config(&library, prefix);
        manager.load(config.clone(), None).await.unwrap();
        let filename = if prefix == "First:" {
            "first.jsonl"
        } else {
            "second.jsonl"
        };
        let output = directory.join(filename);
        let prepared =
            observer::Observer::prepare_portable(observer::ObserverInputs {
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
        let binding = app.provider("dual.echo/v1").await.unwrap().unwrap();
        drop(client);
        scope.close().await.unwrap();

        // 新代保持Active时独立等待旧代清理，不能借最终卸载冲掉泄漏。
        if let Some(code) = previous_code.take() {
            released_while_active(&app, &manager, code, binding).await;
            #[cfg(target_os = "linux")]
            tokio::time::timeout(std::time::Duration::from_secs(3), async {
                while !mapped_native_images().is_disjoint(&previous_images) {
                    let actual = app.provider("dual.echo/v1").await.unwrap();
                    assert_eq!(actual, Some(binding));
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("旧映像应在新代Active时释放");
            #[cfg(target_os = "linux")]
            assert!(
                mapped_native_images().is_disjoint(&previous_images),
                "旧映像仍驻留: old={previous_images:?} current={:?}",
                mapped_native_images()
            );
            let scope = app
                .scope_root("formal.after-cleanup", vec!["dual.echo/v1".into()])
                .await
                .unwrap();
            let client = EchoClient::new(
                scope.require("dual.echo/v1").await.unwrap(),
                scope.context(),
            )
            .unwrap();
            let greeting = client.greet("PTY".into()).await.unwrap().0;
            assert_eq!(greeting, "Second:PTY!");
            drop(client);
            scope.close().await.unwrap();
        }
        previous_code = Some(
            manager.records.borrow()["formal"]
                .prepared
                .library
                .as_ref()
                .unwrap()
                .clone(),
        );
        assert!(previous_code.as_ref().unwrap().live_instances() > 0);
        #[cfg(target_os = "linux")]
        {
            previous_images = mapped_formal_images(&library);
            assert_eq!(previous_images.len(), 1, "当前正式业务唯一映像");
        }
    }
    drop(previous_code);
    manager.unload("formal").await.unwrap();
    let result =
        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            while !manager.list().await.unwrap().retained_code.is_empty() {
                tokio::task::yield_now().await;
            }
        })
        .await;
    assert!(result.is_ok(), "{:?}", app.status().await.unwrap());
    app.shutdown().await.unwrap();
    assert_eq!(app.executor().live_endpoints(), 0);
}

/// 准备完整正式子图；只变更输入前缀，不在宿主测试里复制业务契约。
fn formal_config(library: &Path, prefix: &str) -> ComponentConfig {
    use composition_dual_components::{
        Deployment, DeploymentInputs, EchoInputs, GreeterInputs,
    };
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
    ComponentConfig {
        name: "formal".into(),
        backend: ComponentBackend::Native,
        backend_version: 1,
        backend_options: serde_json::json!({}),
        limits: Default::default(),
        path: library.into(),
        target: ComponentTarget::Assembly {
            definition: Box::new(prepared.definition().clone()),
            inputs: prepared.inputs().clone(),
            ui: false,
        },
        requires: vec![],
        entry: None,
    }
}

async fn released_while_active(
    app: &Application,
    manager: &Manager,
    old: composition_native::NativeLibrary,
    binding: composition_core::BindingId,
) {
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        loop {
            let inventory = manager.list().await.unwrap();
            let current = inventory.modules.iter().find(|m| m.name == "formal");
            let current = current.unwrap();
            assert_eq!(current.state, inventory::ModuleState::Active);
            assert!(current.native_instances > 0);
            let actual = app.provider("dual.echo/v1").await.unwrap();
            assert_eq!(actual, Some(binding));
            if old.live_instances() == 0 && inventory.retained_code.is_empty() {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("新代Active期间旧代码应独立完成异步清理");
    assert_eq!(old.live_instances(), 0);
    assert!(old.try_close().is_ok());
}

#[cfg(target_os = "linux")]
fn mapped_formal_images(source: &Path) -> std::collections::BTreeSet<PathBuf> {
    use sha2::{Digest, Sha256};
    let expected = Sha256::digest(std::fs::read(source).unwrap());
    mapped_native_images()
        .into_iter()
        .filter(|path| {
            let bytes = std::fs::read(path);
            bytes.is_ok_and(|bytes| Sha256::digest(bytes) == expected)
        })
        .collect()
}

#[cfg(target_os = "linux")]
fn mapped_native_images() -> std::collections::BTreeSet<PathBuf> {
    std::fs::read_to_string("/proc/self/maps")
        .unwrap()
        .lines()
        .filter(|line| line.contains("composition-module-"))
        .filter_map(|line| line.split_whitespace().nth(5))
        .map(PathBuf::from)
        .collect()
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
        .block_on(
            tokio::task::LocalSet::new()
                .run_until(exercise(library, fixture.directory())),
        );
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
        .scope_root(
            "echo-observer",
            vec![component::Echo::interface_id().key()],
        )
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
        &[],
        loading::CodeSource::default(),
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
    if let ComponentTarget::Assembly { definition, .. } = &mut mismatched.target
    {
        definition.children.clear();
    }
    assert!(manager.load(mismatched, None).await.is_err());
    let mut changed_input = config(&library, "one");
    if let ComponentTarget::Assembly { definition, .. } =
        &mut changed_input.target
    {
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
