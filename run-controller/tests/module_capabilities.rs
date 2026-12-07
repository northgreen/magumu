//! 真实宿主与晚编译模块共享同一声明，执行回调、附件、审计及撤销。
use composition_compat::{ComponentValue, ExportObject};
use composition_host::{Application, ComponentAssembly};
use composition_native::NativeLibrary;
use magumu_run_controller::{
    ContentBlock, ToolContext, Tools,
    capability::{Directory, service},
    module_capabilities::{attachments, audit, capabilities, tools},
    network_audit,
};
use std::{io::Cursor, path::Path, time::Duration};
use tokio_util::sync::CancellationToken;
#[path = "../../compat-native/tests/dynamic/fixture.rs"]
mod fixture;
#[path = "module_capabilities/probe.rs"]
mod probe;
#[path = "../../test-support/tool_provider.rs"]
mod tool_provider;

#[test]
fn same_declarations_register_execute_and_revoke_builtin_and_module() {
    let mut fixture = fixture::Fixture::new();
    assert!(fixture.directory().exists());
    let source = format!(
        "{}\n{}",
        include_str!("module_capabilities/probe.rs"),
        "fn module() -> composition_native::sdk::Module {\n\
        composition_native::sdk::Module::from_component::<Probe>()\n\
        }\ncomposition_native::export_async_module!(module);"
    );
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let dependencies = format!(
        "magumu_run_controller={{path={:?}}}\n\
        serde_json=\"1\"\n\
        tokio={{version=\"1\",features=[\"rt\",\"time\"]}}\n",
        root.join("run-controller"),
    );
    let (path, _) =
        fixture.build_with_dependencies("capabilities", &source, &dependencies);
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(tokio::task::LocalSet::new().run_until(async {
            exercise(None, true, true).await;
            exercise(None, false, true).await;
            exercise(None, false, false).await;
            for round in 0..8 {
                // SAFETY: 固定宿主后独立编译的可信真实动态库。
                let library =
                    unsafe { NativeLibrary::open_isolated(&path, None).await }
                        .unwrap();
                let image = library.image_path().unwrap().to_owned();
                exercise(Some(&library), round % 2 == 0, round % 4 < 2).await;
                library.drain().await.unwrap();
                assert_eq!(library.live_instances(), 0);
                assert!(library.try_close().is_ok());
                tokio::time::timeout(Duration::from_secs(5), async {
                    while image.exists() {
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                })
                .await
                .unwrap();
                #[cfg(target_os = "linux")]
                assert!(
                    !std::fs::read_to_string("/proc/self/maps")
                        .unwrap()
                        .contains(image.to_str().unwrap())
                );
            }
        }));
}

async fn exercise(
    library: Option<&NativeLibrary>,
    explicit_revoke: bool,
    persistent: bool,
) {
    let directory = tempfile::tempdir().unwrap();
    let app = Application::new();
    app.start().await.unwrap();
    let directory_state = Directory::new(&[]).unwrap();
    service::install(&app, directory_state.clone())
        .await
        .unwrap();
    let registry =
        Tools::in_application(app.clone()).with_capabilities(directory_state);
    // 真实运行提供者拥有唯一存储；模块能力复用同Application的客户端。
    let store = tool_provider::install(&app, directory.path()).await;
    network_audit::install(&app, network_audit::Settings::default(), None)
        .await
        .unwrap();
    tools::install(&app, registry.clone()).await.unwrap();
    attachments::install(&app, store.clone()).await.unwrap();
    audit::install(&app).await.unwrap();
    capabilities::install(&app).await.unwrap();
    let builtin = probe::Probe::prepare(probe::ProbeInputs {}).unwrap();
    let dependencies = builtin.dependencies().to_vec();
    let contracts = builtin.contracts().to_vec();
    let mut module_service = None;
    let prepared = if let Some(library) = library {
        let native = library.clone();
        module_service = Some(
            app.provide(library.contract().clone(), move |owner, executor| {
                let native = native.clone();
                Box::pin(
                    async move { native.object_async(&executor, owner).await },
                )
            })
            .await
            .unwrap(),
        );
        let name = library.contract().interface.key();
        let scope = app
            .scope_root("prepare-module", vec![name.clone()])
            .await
            .unwrap();
        let root = scope.require(&name).await.unwrap();
        let prepared = app
            .prepare_component_module(
                root,
                scope.context(),
                probe::ProbeInputs {}.into_value().unwrap(),
            )
            .await
            .unwrap();
        scope.close().await.unwrap();
        assert_eq!(
            prepared.dependencies(),
            dependencies,
            "内置和外置必须声明相同类型化依赖"
        );
        assert_eq!(prepared.contracts(), contracts);
        prepared
    } else {
        builtin
    };
    let component = app.install_prepared(prepared).await.unwrap();
    let name = probe::Probe::interface_id().key();
    let scope = app
        .scope_root("consumer", vec![name.clone()])
        .await
        .unwrap();
    let client = probe::ProbeClient::new(
        scope.require(&name).await.unwrap(),
        scope.context(),
    )
    .unwrap();
    let mut png = Cursor::new(Vec::new());
    image::DynamicImage::new_rgba8(1, 1)
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    let spec = client.register(png.into_inner(), persistent).await.unwrap();
    assert_ne!(spec.generation, 0);
    assert!(registry.available(&spec));
    let inspection = app
        .scope_root("candidate-inspector", vec![service::INTERFACE.into()])
        .await
        .unwrap();
    let candidates = service::CapabilityServiceClient::new(
        inspection.require(service::INTERFACE).await.unwrap(),
        inspection.context(),
    )
    .unwrap();
    let groups = candidates.snapshot().await.unwrap();
    let group = groups
        .iter()
        .find(|group| group.definition.name == "mcp.probe")
        .expect("模块必须登记自己的真实候选组");
    assert!(!group.approved, "模块登记只能产生候选");

    let (progress, mut events) = tokio::sync::mpsc::channel(16);
    let output = registry
        .execute_content_checked(
            &spec,
            ToolContext {
                subject: magumu_run_controller::ExecutionSubject::Task(22),
                agent: 11,
                task: 22,
                run: 33,
                workspace: directory.path().to_owned(),
                cancel: CancellationToken::new(),
                progress,
            },
            serde_json::json!({}),
            || Box::pin(async { Ok(()) }),
        )
        .await
        .unwrap();
    assert_eq!(output.value, serde_json::json!({"ok": true}));
    assert_eq!(events.recv().await.as_deref(), Some("module-progress"));
    let ContentBlock::Image { image } = &output.content[0] else {
        panic!("模块工具图片必须保留类型化内容");
    };
    assert_eq!((image.width, image.height), (1, 1));
    assert!(!store.read(image).await.unwrap().is_empty());
    let records = network_audit::Client::new(app.clone())
        .page(0, 100)
        .await
        .unwrap();
    assert_eq!(records.records.len(), 1);
    let record = &records.records[0];
    assert_eq!(record.start.correlation.run, Some(33));
    assert_eq!(record.progress.sent_bytes, Some(7));
    assert_eq!(record.outcome, Some(network_audit::Outcome::Completed));

    let stop = CancellationToken::new();
    let (progress, mut cancelled_progress) = tokio::sync::mpsc::channel(16);
    let running_registry = registry.clone();
    let running_spec = spec.clone();
    let context = ToolContext {
        subject: magumu_run_controller::ExecutionSubject::Task(22),
        agent: 11,
        task: 22,
        run: 34,
        workspace: directory.path().into(),
        cancel: stop.clone(),
        progress,
    };
    let running = tokio::task::spawn_local(async move {
        running_registry
            .execute_content_checked(
                &running_spec,
                context,
                serde_json::json!({"wait_cancel": true}),
                || Box::pin(async { Ok(()) }),
            )
            .await
    });
    assert_eq!(
        cancelled_progress.recv().await.as_deref(),
        Some("module-progress")
    );
    assert_eq!(
        cancelled_progress.recv().await.as_deref(),
        Some("waiting-for-cancel")
    );
    stop.cancel();
    let cancelled = tokio::time::timeout(Duration::from_secs(5), running)
        .await
        .unwrap()
        .unwrap();
    assert!(
        matches!(cancelled, Err(magumu_run_controller::Error::Cancelled)),
        "取消推送必须与进度/审计共存，不能占住同请求 ABI 通道"
    );

    if explicit_revoke {
        client.revoke().await.unwrap();
        assert!(!registry.available(&spec));
    }
    drop(client);
    scope.close().await.unwrap();
    assert_eq!(
        registry.available(&spec),
        persistent && !explicit_revoke,
        "session 注册跨短命请求存活；直接注册归调用作用域"
    );
    component.retire().await.unwrap();
    assert!(
        !registry.available(&spec),
        "父组件关闭必须撤销 session 注册"
    );
    assert!(
        candidates
            .snapshot()
            .await
            .unwrap()
            .iter()
            .all(|group| { group.definition.name != "mcp.probe" })
    );
    drop(candidates);
    inspection.close().await.unwrap();
    registry.ready().await.unwrap();
    if let Some(service) = module_service {
        service.retire().await.unwrap();
    }
    drop(registry);
    app.shutdown().await.unwrap();
    assert_eq!(app.executor().live_endpoints(), 0);
}
