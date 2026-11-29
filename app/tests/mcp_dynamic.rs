//! 可信用户加载→类型化组件准备→显式批准→撤销；持久声明仅含凭据引用。
use magumu_agent::{Application, AttachmentStore, Tools};
use magumu_mcp::{bridge::Bridge, component::*};
use serde_json::json;
use std::{cell::RefCell, path::Path, rc::Rc};

#[tokio::test]
async fn dynamic_declaration_uses_same_owner_and_never_grants_role_tools() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let source = root.path().join("server.json");
            let value = json!({"connection": {"transport": "stdio", "settings": {
                "command": "python3", "directory": ".", "args": ["-B",
                    Path::new(env!("CARGO_MANIFEST_DIR"))
                        .join("../mcp/tests/fixtures/server.py").display().to_string(),
                    root.path().join("cancelled").display().to_string()]
            }}});
            std::fs::write(&source, serde_json::to_vec(&value).unwrap()).unwrap();
            let declaration = magumu::mcp::declarations::load(source.display().to_string())
                .await
                .unwrap();
            let app = Application::new();
            app.start().await.unwrap();
            use magumu_agent::{
                Command, Config, Journal, Snapshot,
                capability::{self, Definition, Member},
            };
            let mut config = Config::demo();
            config.external_capabilities = vec!["mcp.dynamic".into()];
            config.capabilities = vec![Definition {
                name: "user.dynamic".into(),
                description: "用户选择的MCP组".into(),
                members: vec![Member::Capability("mcp.dynamic".into())],
            }];
            let directory = capability::Directory::with_external(
                &config.capabilities,
                &config.external_capabilities,
            )
            .unwrap();
            capability::service::install(&app, directory.clone())
                .await
                .unwrap();
            magumu_agent::network_audit::ensure(&app).await.unwrap();
            let tools = Tools::in_application(app.clone()).with_capabilities(directory);
            let bridge = Rc::new(Bridge::new(
                tools.clone(),
                AttachmentStore::new(root.path().join("attachments")),
            ));
            bridge.install_audit(app.clone());
            app.install::<McpService>(McpServiceInputs {
                bridge,
                settings: Rc::new(RefCell::new(Default::default())),
            })
            .await
            .unwrap();
            let scope = app
                .scope("trusted-user-mcp", vec!["app.mcp/v1".into()])
                .await
                .unwrap();
            let client =
                McpServiceClient::new(scope.require("app.mcp/v1").await.unwrap(), scope.context())
                    .unwrap();
            let candidates = client
                .load("dynamic".into(), declaration)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(candidates.len(), 1);
            assert!(tools.snapshot().is_empty());
            let approved = client.approve("dynamic".into()).await.unwrap().unwrap();
            assert_eq!(approved.len(), 1);
            let revision = client.group("dynamic".into()).await.unwrap().unwrap();
            let candidates = capability::service::snapshot(&app).await.unwrap();
            assert!(
                candidates
                    .iter()
                    .any(|candidate| candidate.definition.name == "mcp.dynamic"
                        && !candidate.approved)
            );
            let coordinator = magumu_agent::start_in_application(
                app.clone(),
                config,
                Default::default(),
                tools.clone(),
                Journal::memory(),
                Snapshot::default(),
            )
            .unwrap();
            coordinator
                .command(Command::ApproveCapability {
                    name: "mcp.dynamic".into(),
                    revision,
                })
                .await
                .unwrap();
            assert!(
                capability::service::snapshot(&app)
                    .await
                    .unwrap()
                    .iter()
                    .any(|candidate| candidate.definition.name == "mcp.dynamic"
                        && candidate.approved)
            );
            coordinator
                .command(Command::RevokeCapability {
                    name: "mcp.dynamic".into(),
                })
                .await
                .unwrap();
            assert!(
                magumu_agent::Config::demo()
                    .roles
                    .iter()
                    .all(|role| !role.tools.contains(&approved[0].name))
            );
            let target = root.path().join("saved.json");
            magumu::mcp::declarations::save(
                target.display().to_string(),
                client.declaration("dynamic".into()).await.unwrap().unwrap(),
            )
            .await
            .unwrap();
            let stored = magumu::mcp::declarations::load(target.display().to_string())
                .await
                .unwrap();
            assert!(!stored.enabled);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                assert_eq!(
                    std::fs::metadata(&target).unwrap().permissions().mode() & 0o777,
                    0o600
                );
            }
            client.close("dynamic".into()).await.unwrap().unwrap();
            assert!(!tools.available(&approved[0]));
            scope.close().await.unwrap();
            coordinator.shutdown().await.unwrap();
            app.shutdown().await.unwrap();
            assert_eq!(app.executor().live_endpoints(), 0);
        })
        .await;
}

#[tokio::test]
async fn duplicate_or_unknown_declaration_fields_are_rejected_at_file_edge() {
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("bad.json");
    for text in [
        r#"{"enabled":false,"enabled":true}"#,
        r#"{"connection":{"transport":"stdio","settings":{
            "command":"must-not-start","directory":"/tmp","unknown":true}}}"#,
    ] {
        std::fs::write(&source, text).unwrap();
        assert!(
            magumu::mcp::declarations::load(source.display().to_string())
                .await
                .is_err()
        );
    }
}
