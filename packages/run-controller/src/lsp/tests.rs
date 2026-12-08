//! 仅本地进程与临时磁盘的受管提供者验收。
use super::*;
use crate::ToolSpec;
use composition_compat::{ExportObject, GuestContext, LocalExecutor, Object};
use serde_json::json;
use std::{path::Path, time::Duration};

#[derive(composition_host::Component)]
#[component(
    contracts = vec![magumu_tools_provider::hosting::Factory::contract()],
    exports = export_factory,
)]
struct FactoryAssembly {
    #[input]
    application: crate::Application,
    #[input]
    root: std::path::PathBuf,
}
fn export_factory(
    instance: Rc<FactoryAssembly>,
    owner: GuestContext,
    executor: LocalExecutor,
) -> composition_compat::Result<Vec<Object>> {
    let store = magumu_tools_provider::runtime::AttachmentStore::new(
        instance.root.clone(),
    );
    let factory = magumu_tools_provider::runtime::hosting::factory(
        instance.application.clone(),
        store,
    )
    .map_err(|error| composition_compat::Error::Script(error.to_string()))?;
    Ok(vec![Rc::new(factory).export(&executor, owner)?])
}
pub(super) async fn install_factory(app: &crate::Application, root: &Path) {
    // 安装读取宿主根，幂等启动同时覆盖已启动的LSP夹具。
    app.start().await.unwrap();
    app.install::<FactoryAssembly>(FactoryAssemblyInputs {
        application: app.clone(),
        root: root.join("attachments"),
    })
    .await
    .unwrap();
}
fn context(root: &Path) -> (ToolContext, tokio::sync::mpsc::Receiver<String>) {
    let (progress, received) = tokio::sync::mpsc::channel(32);
    (
        ToolContext {
            subject: crate::ExecutionSubject::ConversationTurn(1),
            agent: 1,
            task: 1,
            run: 1,
            workspace: root.into(),
            cancel: tokio_util::sync::CancellationToken::new(),
            progress,
        },
        received,
    )
}
fn diagnostic(tools: &Tools) -> ToolSpec {
    tools
        .snapshot()
        .into_iter()
        .find(|spec| spec.name == "lsp.diagnostics")
        .unwrap()
}
#[tokio::test]
async fn crashed_server_has_typed_error_and_is_reaped() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            tokio::fs::write(root.path().join("main.c"), "main")
                .await
                .unwrap();
            let app = crate::Application::new();
            install_factory(&app, root.path()).await;
            let tools = Tools::in_application(app.clone());
            let settings = Settings {
                servers: vec![Server {
                    name: "exit".into(),
                    workspace: root.path().into(),
                    language: "c".into(),
                    program: "python3".into(),
                    args: vec!["-c".into(), "import sys; sys.exit(0)".into()],
                    timeout_ms: 3000,
                }],
            };
            let runtime = install(&app, &tools, settings, true).unwrap();
            let (context, _received) = context(root.path());
            let result = tools
                .execute(
                    &diagnostic(&tools),
                    context,
                    json!({"server":"exit","path":"main.c"}),
                )
                .await;
            assert!(matches!(result, Err(Error::Lsp(Failure::Crashed))));
            runtime.close().await.unwrap();
            app.shutdown().await.unwrap();
        })
        .await;
}
#[tokio::test]
async fn disabled_has_no_tools_and_untrusted_is_rejected() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = crate::Application::new();
            let tools = Tools::in_application(app.clone());
            let runtime =
                install(&app, &tools, Settings::default(), false).unwrap();
            assert!(tools.snapshot().is_empty());
            let settings = Settings {
                servers: vec![Server {
                    name: "local".into(),
                    workspace: std::env::temp_dir(),
                    language: "c".into(),
                    program: "clangd".into(),
                    args: vec![],
                    timeout_ms: 3000,
                }],
            };
            assert!(matches!(
                install(&app, &tools, settings, false),
                Err(Error::PermissionDenied(_))
            ));
            runtime.close().await.unwrap();
            app.shutdown().await.unwrap();
        })
        .await;
}
#[tokio::test]
async fn real_clangd_saved_file_diagnostics_change() {
    let Ok(program) = std::env::var("MAGUMU_TEST_CLANGD") else {
        return;
    };
    tokio::task::LocalSet::new()
        .run_until(async move {
            let root = tempfile::tempdir().unwrap();
            let path = root.path().join("main.c");
            tokio::fs::write(&path, "int main(void) { return missing; }\n")
                .await
                .unwrap();
            let app = crate::Application::new();
            install_factory(&app, root.path()).await;
            let tools = Tools::in_application(app.clone());
            let runtime = install(
                &app,
                &tools,
                Settings {
                    servers: vec![Server {
                        name: "clangd".into(),
                        workspace: root.path().into(),
                        language: "c".into(),
                        program,
                        args: vec!["--background-index=0".into()],
                        timeout_ms: 20000,
                    }],
                },
                true,
            )
            .unwrap();
            let spec = diagnostic(&tools);
            let args = json!({"server":"clangd","path":"main.c"});
            let (context, _received) = context(root.path());
            let call = |args| tools.execute(&spec, context.clone(), args);
            let first = tokio::time::timeout(
                Duration::from_secs(20),
                call(args.clone()),
            )
            .await
            .unwrap()
            .unwrap();
            assert!(!first["result"].as_array().unwrap().is_empty(), "{first}");
            tokio::fs::write(&path, "int main(void) { return 0; }\n")
                .await
                .unwrap();
            let second =
                tokio::time::timeout(Duration::from_secs(20), call(args))
                    .await
                    .unwrap()
                    .unwrap();
            assert!(
                second["result"].as_array().unwrap().is_empty(),
                "{second}"
            );
            assert_ne!(first["sha256"], second["sha256"]);
            runtime.close().await.unwrap();
            app.shutdown().await.unwrap();
        })
        .await;
}
