//! 独立目录 core 协议、可信检查点批准、owner退役与精确恢复。
use magumu_agent::{
    capability::{self, Definition, Directory, Member},
    *,
};
use std::collections::BTreeMap;

fn definition(tools: &[&str]) -> Definition {
    Definition {
        name: "mcp.local".into(),
        description: "本地服务器工具".into(),
        members: tools
            .iter()
            .map(|name| Member::Tool((*name).into()))
            .collect(),
    }
}
async fn register(app: &Application, value: Definition) -> (composition_host::Scope, u64) {
    let scope = app
        .scope("mcp.server", vec![capability::service::INTERFACE.into()])
        .await
        .unwrap();
    let object = scope.require(capability::service::INTERFACE).await.unwrap();
    let api = capability::service::CapabilityServiceClient::new(object, scope.context()).unwrap();
    let revision = api.register(value).await.unwrap().unwrap();
    (scope, revision)
}
fn config() -> Config {
    let mut config = Config::demo();
    config.external_capabilities = vec!["mcp.local".into()];
    config.roles[0].capabilities = vec!["mcp.local".into()];
    config.roles[0].tools.clear();
    config
}
#[tokio::test]
async fn staged_extensions_need_trusted_checkpoint_and_owner_retirement_revokes() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let path = root.path().join("journal");
            let app = Application::new();
            app.start().await.unwrap();
            let config = config();
            let directory = Directory::with_external(&[], &config.external_capabilities).unwrap();
            capability::service::install(&app, directory.clone())
                .await
                .unwrap();
            let tools = Tools::in_application(app.clone()).with_capabilities(directory.clone());
            let (journal, snapshot) = Journal::open(&path).unwrap();
            let client = start_in_application(
                app.clone(),
                config.clone(),
                BTreeMap::new(),
                tools,
                journal,
                snapshot,
            )
            .unwrap();
            // 公开管理入口等待装配；候选生命周期属于服务器作用域。
            client.snapshot().await.unwrap();
            let (owner, revision) = register(&app, definition(&["fs.read"])).await;
            assert!(
                !directory
                    .resolve(&config.roles[0])
                    .unwrap()
                    .contains("fs.read")
            );
            client
                .command(Command::ApproveCapability {
                    name: "mcp.local".into(),
                    revision,
                })
                .await
                .unwrap();
            assert!(
                directory
                    .resolve(&config.roles[0])
                    .unwrap()
                    .contains("fs.read")
            );
            assert_eq!(
                client
                    .durable_snapshot()
                    .await
                    .unwrap()
                    .capability_grants
                    .len(),
                1
            );
            let frozen = directory.resolve(&config.roles[0]).unwrap();
            let api = capability::service::CapabilityServiceClient::new(
                owner.require(capability::service::INTERFACE).await.unwrap(),
                owner.context(),
            )
            .unwrap();
            for reference in ["mcp.local", "missing.group"] {
                let invalid = Definition {
                    name: "mcp.local".into(),
                    description: "非法候选".into(),
                    members: vec![Member::Capability(reference.into())],
                };
                assert!(api.register(invalid).await.unwrap().is_err());
                assert_eq!(directory.resolve(&config.roles[0]).unwrap(), frozen);
            }
            owner.close().await.unwrap();
            capability::service::snapshot(&app).await.unwrap();
            assert!(
                !directory
                    .resolve(&config.roles[0])
                    .unwrap()
                    .contains("fs.read")
            );
            client.shutdown().await.unwrap();
            app.shutdown().await.unwrap();
            drop(client);
            drop(app);
            let (journal, snapshot) = Journal::open(&path).unwrap();
            assert_eq!(snapshot.capability_grants[0].revision, revision);
            let app = Application::new();
            app.start().await.unwrap();
            let directory = Directory::with_external(&[], &config.external_capabilities).unwrap();
            capability::service::install(&app, directory.clone())
                .await
                .unwrap();
            let tools = Tools::in_application(app.clone()).with_capabilities(directory.clone());
            let client = start_in_application(
                app.clone(),
                config.clone(),
                BTreeMap::new(),
                tools,
                journal,
                snapshot,
            )
            .unwrap();
            client.snapshot().await.unwrap();
            let (owner, restored) = register(&app, definition(&["fs.read"])).await;
            assert_eq!(restored, revision);
            assert!(
                !directory
                    .resolve(&config.roles[0])
                    .unwrap()
                    .retains(&frozen, "fs.read")
            );
            assert!(
                directory
                    .resolve(&config.roles[0])
                    .unwrap()
                    .contains("fs.read")
            );
            // 新工具集合即使同名也只生成候选，旧批准无法覆盖写工具。
            let api = capability::service::CapabilityServiceClient::new(
                owner.require(capability::service::INTERFACE).await.unwrap(),
                owner.context(),
            )
            .unwrap();
            let changed = api
                .register(definition(&["fs.read", "fs.patch"]))
                .await
                .unwrap()
                .unwrap();
            assert_ne!(changed, revision);
            assert!(
                !directory
                    .resolve(&config.roles[0])
                    .unwrap()
                    .contains("fs.patch")
            );
            assert!(
                client
                    .command(Command::ApproveCapability {
                        name: "mcp.local".into(),
                        revision
                    })
                    .await
                    .is_err()
            );
            client
                .command(Command::ApproveCapability {
                    name: "mcp.local".into(),
                    revision: changed,
                })
                .await
                .unwrap();
            assert!(
                directory
                    .resolve(&config.roles[0])
                    .unwrap()
                    .contains("fs.patch")
            );
            client
                .command(Command::RevokeCapability {
                    name: "mcp.local".into(),
                })
                .await
                .unwrap();
            assert!(
                !directory
                    .resolve(&config.roles[0])
                    .unwrap()
                    .contains("fs.read")
            );
            assert!(
                client
                    .durable_snapshot()
                    .await
                    .unwrap()
                    .capability_grants
                    .is_empty()
            );
            owner.close().await.unwrap();
            client.shutdown().await.unwrap();
            app.shutdown().await.unwrap();
            drop(client);
            drop(app);
            let (_, revoked) = Journal::open(&path).unwrap();
            assert!(revoked.capability_grants.is_empty());
            assert_eq!(
                revoked.roles["implementer"].capabilities,
                config.roles[0].capabilities
            );
            assert!(revoked.roles["implementer"].tools.is_empty());
        })
        .await;
}
