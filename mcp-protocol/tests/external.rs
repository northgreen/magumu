//! 固定宿主只链接纯协议，晚加载真实 MCP DLL，经原 Tools 执行。
use composition_compat::{ComponentValue, Data, ExportObject};
use composition_native::NativeLibrary;
use magumu_mcp_protocol::service::{
    Inputs, Management, ManagementClient, Request, Response,
};
use magumu_run_controller::module_capabilities::{
    attachments, audit, capabilities, tools,
};
use magumu_run_controller::{Application, AttachmentStore, ToolContext, Tools};
use std::path::Path;
use tokio_util::sync::CancellationToken;
#[path = "external/model.rs"]
mod model;
#[path = "external/oauth.rs"]
mod oauth;
#[path = "external/settings.rs"]
mod settings;
#[path = "../../test-support/tool_provider.rs"]
mod tool_provider;

#[test]
#[ignore = "需先固定此宿主，再单独构建 MCP_MODULE_PATH 指定的 DLL"]
fn late_module_uses_original_tools_and_retires() {
    let path = std::env::var("MCP_MODULE_PATH").expect("MCP_MODULE_PATH");
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(tokio::task::LocalSet::new().run_until(async {
            for round in 0..8 {
                let library =
                    unsafe { NativeLibrary::open_isolated(&path, None).await }
                        .unwrap();
                let image = library.image_path().unwrap().to_owned();
                exercise(&library, round % 2 == 1).await;
                library.drain().await.unwrap();
                assert_eq!(library.live_instances(), 0);
                assert!(library.try_close().is_ok());
                tokio::time::timeout(
                    std::time::Duration::from_secs(5),
                    async {
                        while image.exists() {
                            tokio::time::sleep(
                                std::time::Duration::from_millis(5),
                            )
                            .await;
                        }
                    },
                )
                .await
                .unwrap();
                #[cfg(target_os = "linux")]
                assert!(
                    !std::fs::read_to_string("/proc/self/maps")
                        .unwrap()
                        .contains(image.to_str().unwrap())
                );
                eprintln!("round={round} instances=0 endpoints=0 maps=0");
            }
        }));
}
async fn exercise(library: &NativeLibrary, deny: bool) {
    let root = tempfile::tempdir().unwrap();
    let http_root = tempfile::tempdir().unwrap();
    let mut http = tokio::process::Command::new("python3")
        .arg("-B")
        .arg(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .parent()
                .unwrap()
                .join("mcp/tests/fixtures/http_server.py"),
        )
        .arg(http_root.path())
        .arg(std::env::var("USER").unwrap())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while !http_root.path().join("address").exists() {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    let port =
        std::fs::read_to_string(http_root.path().join("address")).unwrap();
    let oauth = oauth::Peer::start().await;
    let app = Application::new();
    // 晚加载模块和工具提供者共用已经创建的宿主根。
    app.start().await.unwrap();
    tool_provider::install(&app, root.path()).await;
    let directory =
        magumu_run_controller::capability::Directory::with_external(
            &model::groups(),
            &["mcp.model".into()],
        )
        .unwrap();
    magumu_run_controller::capability::service::install(
        &app,
        directory.clone(),
    )
    .await
    .unwrap();
    let registry =
        Tools::in_application(app.clone()).with_capabilities(directory);
    tools::install(&app, registry.clone()).await.unwrap();
    let store = AttachmentStore::new(root.path().join("attachments"));
    attachments::install(&app, store.clone()).await.unwrap();
    magumu_run_controller::network_audit::install(
        &app,
        magumu_run_controller::network_audit::Settings {
            mode: magumu_run_controller::network_audit::Mode::Required,
            ..Default::default()
        },
        Some(root.path().join("audit")),
    )
    .await
    .unwrap();
    audit::install(&app).await.unwrap();
    capabilities::install(&app).await.unwrap();
    let code = app.scope_root("mcp.code", vec![]).await.unwrap();
    let object = library
        .object_async(&app.executor(), code.context())
        .await
        .unwrap();
    let settings = settings::build(root.path(), &port, oauth.settings());
    let inputs = Inputs {
        settings: Data::from_json(serde_json::to_value(settings).unwrap())
            .unwrap(),
        oauth_root: root.path().join("oauth").display().to_string(),
    };
    let prepared = app
        .prepare_component_module(
            object,
            code.context(),
            inputs.into_value().unwrap(),
        )
        .await
        .unwrap()
        .retain(code);
    let component = app.install_prepared(prepared).await.unwrap();
    let name = Management::interface_id().key();
    let scope = app
        .scope_root("mcp.requests", vec![name.clone()])
        .await
        .unwrap();
    let client = ManagementClient::new(
        scope.require(&name).await.unwrap(),
        scope.context(),
    )
    .unwrap();
    let audit = client.clone();
    let audit_task = tokio::task::spawn_local(async move {
        audit.request(Request::AuditPump).await
    });
    let pump = client.clone();
    let pump_task =
        tokio::task::spawn_local(
            async move { pump.request(Request::Pump).await },
        );
    client.request(Request::Start).await.unwrap().unwrap();
    let specs = client.open("local".into()).await.unwrap().unwrap();
    assert_eq!(specs.len(), 1);
    assert!(registry.snapshot().is_empty());
    let approved = client.approve("local".into()).await.unwrap().unwrap();
    let spec = &approved[0];
    let context = || ToolContext {
        subject: magumu_run_controller::ExecutionSubject::Task(22),
        agent: 11,
        task: 22,
        run: 33,
        workspace: root.path().into(),
        cancel: CancellationToken::new(),
        progress: tokio::sync::mpsc::channel(16).0,
    };
    let denied = registry
        .execute_checked(spec, context(), serde_json::json!({}), || {
            Box::pin(async {
                Err(magumu_run_controller::Error::PermissionDenied(
                    "字段拒绝".into(),
                ))
            })
        })
        .await;
    assert!(matches!(
        denied,
        Err(magumu_run_controller::Error::PermissionDenied(_))
    ));
    assert!(!root.path().join("marker.calls").exists());
    let output = registry
        .execute(spec, context(), serde_json::json!({}))
        .await
        .unwrap();
    assert_eq!(output["content"][0]["text"], "精确结果😀");
    assert!(root.path().join("marker.calls").exists());
    let resources = client
        .resources("local".into(), None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        client
            .resource("local".into(), resources.entries[0].name.clone())
            .await
            .unwrap()
            .unwrap()[0]
            .text,
        "明确选取的资源"
    );
    registry
        .execute(spec, context(), serde_json::json!({"flag":"remove"}))
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        while registry.available(spec) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(
        client
            .approve("local".into())
            .await
            .unwrap()
            .unwrap()
            .is_empty()
    );
    client.open("image".into()).await.unwrap().unwrap();
    let images = client.approve("image".into()).await.unwrap().unwrap();
    let output = registry
        .execute_content_checked(
            &images[0],
            context(),
            serde_json::json!({}),
            || Box::pin(async { Ok(()) }),
        )
        .await
        .unwrap();
    let magumu_run_controller::ContentBlock::Image { image } =
        &output.content[0]
    else {
        panic!("DLL返回的图片必须经过宿主AttachmentStore");
    };
    assert_eq!(
        store.read(image).await.unwrap(),
        std::fs::read(root.path().join("expected.png")).unwrap()
    );
    assert_eq!((image.width, image.height), (2, 1));
    assert_eq!(output.value["content"][0]["text"], "first");
    assert_eq!(
        output.value["structuredContent"]["nested"]["exact"],
        serde_json::json!([1, "原结构", null])
    );
    assert_eq!(output.value["_meta"]["fixture"]["retained"], true);
    assert_eq!(output.value["content"][1]["image"]["digest"], image.digest);
    assert!(output.value["content"][1].get("data").is_none());
    client.close("image".into()).await.unwrap().unwrap();
    oauth.exercise(&client, &registry, root.path()).await;
    client.open("http".into()).await.unwrap().unwrap();
    let http_specs = client.approve("http".into()).await.unwrap().unwrap();
    let http_output = registry
        .execute(&http_specs[0], context(), serde_json::json!({}))
        .await
        .unwrap();
    assert_eq!(http_output["content"][0]["text"], "HTTP真实结果");
    // 超过审计并发准入容量，逐次完成必须及时归还配额。
    for _ in 0..35 {
        registry
            .execute(&http_specs[0], context(), serde_json::json!({}))
            .await
            .unwrap();
    }
    client.close("http".into()).await.unwrap().unwrap();
    let inspect = app
        .scope_root(
            "audit.inspect",
            vec![magumu_run_controller::network_audit::INTERFACE.into()],
        )
        .await
        .unwrap();
    let audit_client =
        magumu_run_controller::network_audit::NetworkAuditClient::new(
            inspect
                .require(magumu_run_controller::network_audit::INTERFACE)
                .await
                .unwrap(),
            inspect.context(),
        )
        .unwrap();
    let page = audit_client.page(0, 100).await.unwrap().unwrap();
    assert!(!page.records.is_empty());
    assert_eq!(page.gaps, 0);
    assert!(page.records.iter().all(|record| record.outcome.is_some()));
    assert!(page.records.iter().all(|record| record.outcome
        != Some(magumu_run_controller::network_audit::Outcome::Interrupted)));
    assert!(
        page.records
            .iter()
            .any(|record| record.start.correlation.agent == Some(11)
                && record.start.correlation.task == Some(22)
                && record.start.correlation.run == Some(33))
    );
    assert!(page.records.iter().any(|record| record.outcome
        == Some(magumu_run_controller::network_audit::Outcome::Completed)));
    for record in page.records.iter().filter(|record| {
        record.start.purpose
            == magumu_run_controller::network_audit::Purpose::Mcp
    }) {
        assert_eq!(record.start.sent_bytes, None);
        assert_eq!(record.progress.sent_bytes, None);
        assert_eq!(record.progress.received_bytes, None);
        assert_eq!(record.progress.status, None);
    }
    inspect.close().await.unwrap();
    model::exercise(&app, &registry, &client, root.path(), deny).await;
    client.request(Request::Stop).await.unwrap().unwrap();
    assert!(matches!(
        pump_task.await.unwrap().unwrap().unwrap(),
        Response::Done
    ));
    assert!(matches!(
        audit_task.await.unwrap().unwrap().unwrap(),
        Response::Done
    ));
    scope.close().await.unwrap();
    component.retire().await.unwrap();
    app.shutdown().await.unwrap();
    assert_eq!(app.executor().live_endpoints(), 0);
    http.kill().await.unwrap();
    oauth.stop().await;
}
