//! 实际邻接清单发现到可信命令、模型续写和组合根关闭的安装目录验收。
use super::*;
use crate::mcp;
use composition_compat::ExportObject;
use magumu_mcp_protocol::{
    Connection, Lifecycle, ServerSettings, Settings, StdioSettings,
};
use magumu_run_controller::{
    Application, Error, Tools, capability, network_audit,
};
use std::{path::Path, time::Duration};
use tokio_util::sync::CancellationToken;
#[path = "../../../mcp-protocol/tests/external/model.rs"]
mod model;

fn settings(root: &Path) -> Settings {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join("mcp/tests/fixtures");
    let mut settings = Settings::default();
    for name in ["local", "model", "image", "error", "unsupported"] {
        let args = if matches!(name, "local" | "model") {
            vec![
                "-B".into(),
                fixture.join("server.py").display().to_string(),
                root.join(name).display().to_string(),
            ]
        } else {
            vec![
                "-B".into(),
                fixture.join("evidence_server.py").display().to_string(),
                root.display().to_string(),
                name.into(),
            ]
        };
        settings.servers.insert(
            name.into(),
            ServerSettings {
                enabled: false,
                oauth: None,
                connection: Connection::Stdio(StdioSettings {
                    command: "python3".into(),
                    args,
                    directory: root.into(),
                    environment: Default::default(),
                    lifecycle: Lifecycle::Initialize,
                    startup_ms: 3000,
                }),
            },
        );
    }
    settings
}
async fn application(root: &Path) -> (Application, Tools) {
    let app = Application::new();
    app.start().await.unwrap();
    crate::tool_runtime::install_attachments(
        &app,
        magumu_run_controller::AttachmentStore::user().unwrap(),
    )
    .await
    .unwrap();
    let directory = capability::Directory::with_external(
        &model::groups(),
        &["mcp.model".into()],
    )
    .unwrap();
    capability::service::install(&app, directory.clone())
        .await
        .unwrap();
    let tools = Tools::in_application(app.clone()).with_capabilities(directory);
    network_audit::install(
        &app,
        network_audit::Settings {
            mode: network_audit::Mode::Required,
            ..Default::default()
        },
        Some(root.join("audit")),
    )
    .await
    .unwrap();
    (app, tools)
}
async fn commands(
    app: &Application,
    mcp: &McpServiceClient,
    client: magumu_session_api::Client,
) {
    let scope = app
        .scope_root("trusted.mcp.commands", vec![])
        .await
        .unwrap();
    let object = Rc::new(Handler {
        client,
        mcp: mcp.clone(),
    })
    .export(&app.executor(), scope.context())
    .unwrap();
    let handler =
        registry::CommandHandlerClient::new(object, scope.context()).unwrap();
    for (text, expected) in [
        ("/mcp list", "local"),
        ("/mcp open local", "generation=0"),
        ("/mcp resources local", "mcp://fixture/note"),
        ("/mcp read local mcp://fixture/note", "明确选取的资源"),
        ("/mcp prompts local", "review"),
        (
            "/mcp prompt local review subject=外置验证",
            "仅供用户检查：外置验证",
        ),
        ("/mcp close local", "服务器已撤回并关闭"),
    ] {
        let result = handler
            .invoke(registry::Invocation {
                text: text.into(),
                generation: 1,
                window: None,
                buffer: None,
                agent: None,
            })
            .await
            .unwrap()
            .unwrap();
        let (registry::Execution::Notice(value)
        | registry::Execution::UserText(value)) = result
        else {
            panic!("MCP管理命令不得产生无关业务动作");
        };
        assert!(value.contains(expected), "{text}: {value}");
    }
    scope.close().await.unwrap();
}
async fn contents(
    app: &Application,
    tools: &Tools,
    client: &McpServiceClient,
    root: &Path,
) {
    for mode in ["image", "error", "unsupported"] {
        client.open(mode.into()).await.unwrap().unwrap();
        let specs = client.approve(mode.into()).await.unwrap().unwrap();
        let result = tools
            .execute_content_checked(
                &specs[0],
                magumu_run_controller::ToolContext {
                    subject: magumu_run_controller::ExecutionSubject::Task(22),
                    agent: 11,
                    task: 22,
                    run: 33,
                    workspace: root.into(),
                    cancel: CancellationToken::new(),
                    progress: tokio::sync::mpsc::channel(8).0,
                },
                serde_json::json!({}),
                || Box::pin(async { Ok(()) }),
            )
            .await;
        if mode == "image" {
            let output = result.unwrap();
            let magumu_run_controller::ContentBlock::Image { image } =
                &output.content[0]
            else {
                panic!("图片必须通过唯一宿主附件库");
            };
            assert_eq!((image.width, image.height), (2, 1));
            let store = magumu_run_controller::AttachmentStore::user().unwrap();
            store.attach(app).unwrap();
            assert_eq!(
                store.read(image).await.unwrap(),
                std::fs::read(root.join("expected.png")).unwrap()
            );
            assert!(output.value["content"][1].get("data").is_none());
        } else {
            assert!(
                matches!(result, Err(Error::InvalidOutput(_))),
                "{mode}: {result:?}"
            );
        }
        client.close(mode.into()).await.unwrap().unwrap();
    }
}
#[tokio::test]
#[ignore = "先固定此宿主到真实安装目录，再独立构建模块并写入邻接官方清单"]
async fn installed_manifest_commands_model_and_parent_shutdown_eight_rounds() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let installation = crate::distribution::Installation::current().unwrap();
            assert!(
                installation
                    .module_names()
                    .any(|name| name == "magumu_mcp_module")
            );
            for round in 0..8 {
                let root = tempfile::tempdir().unwrap();
                let (app, tools) = application(root.path()).await;
                let runtime = mcp::install(&app, tools.clone(), settings(root.path()))
                    .await
                    .unwrap();
                let image = runtime.image_path();
                let name = magumu_mcp_protocol::service::Management::interface_id().key();
                let scope = app
                    .scope_root("installed.consumer", vec![name.clone()])
                    .await
                    .unwrap();
                let client =
                    McpServiceClient::new(scope.require(&name).await.unwrap(), scope.context())
                        .unwrap();
                contents(&app, &tools, &client, root.path()).await;
                if round % 2 == 0 {
                    model::exercise_with_setup(
                        &app,
                        &tools,
                        &client,
                        root.path(),
                        false,
                        |actor| commands(&app, &client, actor),
                    )
                    .await;
                } else {
                    model::exercise(&app, &tools, &client, root.path(), true).await;
                }
                scope.close().await.unwrap();
                tokio::time::timeout(Duration::from_secs(10), runtime.close())
                    .await
                    .unwrap()
                    .unwrap();
                tokio::time::timeout(Duration::from_secs(10), app.shutdown())
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(app.executor().live_endpoints(), 0);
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
                eprintln!("installed round={round} endpoints=0 image_removed=true maps=0");
            }
        })
        .await;
}
#[tokio::test]
#[ignore = "在清单或模块缺失的隔离安装目录运行"]
async fn missing_official_module_is_precise_and_has_no_project_fallback() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (app, tools) = application(root.path()).await;
            let result = mcp::install(&app, tools, settings(root.path())).await;
            let Err(Error::Configuration(error)) = result else {
                panic!("缺失官方模块必须明确拒绝");
            };
            let expected = std::env::var("MCP_EXPECTED_ERROR").unwrap();
            assert!(error.contains(&expected), "{error}");
            app.shutdown().await.unwrap();
            assert_eq!(app.executor().live_endpoints(), 0);
        })
        .await;
}
