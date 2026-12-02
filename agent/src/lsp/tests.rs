//! 仅本地进程与临时磁盘的生产连接验收。
use super::*;

#[tokio::test]
async fn crashed_server_has_typed_error_and_is_reaped() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let application = crate::Application::new();
            application.start().await.unwrap();
            let server = Server {
                name: "exit".into(),
                workspace: root.path().into(),
                language: "c".into(),
                program: "python3".into(),
                args: vec!["-c".into(), "import sys; sys.exit(0)".into()],
                timeout_ms: 3000,
            };
            let result =
                session::Session::connect(&server, &application, 1).await;
            assert!(matches!(result, Err(Error::Lsp(Failure::Crashed))));
            application.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn local_server_tools_follow_disk_and_reject_old_push() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let path = root.path().join("main.c");
            tokio::fs::write(&path, "missing").await.unwrap();
            let application = crate::Application::new();
            application.start().await.unwrap();
            let tools = Tools::in_application(application.clone());
            let settings = Settings {
                servers: vec![Server {
                    name: "fake".into(),
                    workspace: root.path().into(),
                    language: "c".into(),
                    program: "python3".into(),
                    args: vec![
                        concat!(
                            env!("CARGO_MANIFEST_DIR"),
                            "/src/lsp/fake_server.py"
                        )
                        .into(),
                    ],
                    timeout_ms: 3000,
                }],
            };
            let runtime =
                install(&application, &tools, settings, true).unwrap();
            let (progress, _receiver) = tokio::sync::mpsc::channel(8);
            let context = ToolContext {
                subject: crate::ExecutionSubject::ConversationTurn(1),
                agent: 1,
                task: 1,
                run: 1,
                workspace: root.path().into(),
                cancel: tokio_util::sync::CancellationToken::new(),
                progress,
            };
            let args = json!({"server":"fake", "path":"main.c",
            "line":0,"character":0});
            let specs = tools.snapshot();
            let diagnostics = specs
                .iter()
                .find(|spec| spec.name == "lsp.diagnostics")
                .unwrap();
            let first = tools
                .execute(diagnostics, context.clone(), args.clone())
                .await
                .unwrap();
            assert_eq!(first["result"][0]["message"], "missing");
            tokio::fs::write(&path, "main").await.unwrap();
            let second = tools
                .execute(diagnostics, context.clone(), args.clone())
                .await
                .unwrap();
            assert_eq!(second["result"], json!([]));
            assert_ne!(first["sha256"], second["sha256"]);
            for spec in
                specs.iter().filter(|spec| spec.name != "lsp.diagnostics")
            {
                let result = tools
                    .execute(spec, context.clone(), args.clone())
                    .await
                    .unwrap();
                assert!(!result["result"].is_null());
            }
            runtime.close().await.unwrap();
            assert!(tools.snapshot().is_empty());
            application.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn disabled_has_no_tools_and_untrusted_is_rejected() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let application = crate::Application::new();
            let tools = Tools::in_application(application.clone());
            let runtime =
                install(&application, &tools, Settings::default(), false)
                    .unwrap();
            assert!(tools.snapshot().is_empty());
            assert!(runtime.servers.is_empty());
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
                install(&application, &tools, settings, false),
                Err(Error::PermissionDenied(_))
            ));
            application.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn utf16_boundary_and_cross_root_result_are_explicit() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("unicode.c");
    tokio::fs::write(&path, "a😀z").await.unwrap();
    assert!(validate_position(&path, 0, 1).await.is_ok());
    assert!(validate_position(&path, 0, 2).await.is_err());
    assert!(validate_position(&path, 0, 3).await.is_ok());
    assert!(
        authorize_result(&json!({"uri":"file:///etc/passwd"}), root.path())
            .is_err()
    );
}

#[tokio::test]
async fn real_clangd_saved_file_diagnostics_change() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let program = match std::env::var("MAGUMU_TEST_CLANGD") {
                Ok(program) => program,
                Err(_) => return,
            };
            let root = tempfile::tempdir().unwrap();
            let path = root.path().join("main.c");
            tokio::fs::write(&path, "int main(void) { return missing; }\n")
                .await
                .unwrap();
            let application = crate::Application::new();
            application.start().await.unwrap();
            let settings = Server {
                name: "clangd".into(),
                workspace: root.path().into(),
                language: "c".into(),
                program,
                args: vec!["--background-index=0".into()],
                timeout_ms: 20000,
            };
            let mut session = tokio::time::timeout(
                Duration::from_secs(20),
                session::Session::connect(&settings, &application, 1),
            )
            .await
            .unwrap()
            .unwrap();
            let args = json!({"line":0,"character":4});
            let first = tokio::time::timeout(
                Duration::from_secs(20),
                query(
                    &mut session,
                    &path,
                    root.path(),
                    "c",
                    "textDocument/diagnostic",
                    "",
                    &args,
                ),
            )
            .await
            .unwrap()
            .unwrap();
            assert!(!first["result"].as_array().unwrap().is_empty(), "{first}");
            tokio::fs::write(&path, "int main(void) { return 0; }\n")
                .await
                .unwrap();
            let second = tokio::time::timeout(
                Duration::from_secs(20),
                query(
                    &mut session,
                    &path,
                    root.path(),
                    "c",
                    "textDocument/diagnostic",
                    "",
                    &args,
                ),
            )
            .await
            .unwrap()
            .unwrap();
            assert!(
                second["result"].as_array().unwrap().is_empty(),
                "{second}"
            );
            assert_ne!(first["sha256"], second["sha256"]);
            session.transport.close().await.unwrap();
            application.shutdown().await.unwrap();
        })
        .await;
}
