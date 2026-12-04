#[path = "../../test-support/tool_provider.rs"]
mod tool_provider;
use composition_compat::{
    ComponentValue, Contract, Effect, InterfaceId, Method, Object, Shape,
    Value as Wire,
};
use magumu_orchestration::*;
use serde_json::json;
use std::{
    cell::RefCell,
    collections::{BTreeMap, VecDeque},
    rc::Rc,
    time::Duration,
};
async fn wait(client: &Client, check: impl Fn(&Snapshot) -> bool) -> Snapshot {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let snapshot = client.snapshot().await.unwrap();
            if check(&snapshot) {
                return snapshot;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap()
}
async fn hold_workspace(
    app: &Application,
    root: std::path::PathBuf,
) -> composition_host::Scope {
    // 通过真正的工作区服务持锁；取消观察结束不自动释放锁回执。
    let scope = app
        .scope(
            "test.hold-workspace",
            vec![components::workspace::INTERFACE.into()],
        )
        .await
        .unwrap();
    let lock = scope
        .require(components::workspace::INTERFACE)
        .await
        .unwrap();
    let cancellation = Contract {
        interface: InterfaceId {
            namespace: "agent".into(),
            name: "cancellation".into(),
            major: 1,
        },
        types: Default::default(),
        methods: BTreeMap::from([(
            "wait".into(),
            Method {
                arguments: vec![],
                output: Shape::Null,
            },
        )]),
    };
    let release = tokio_util::sync::CancellationToken::new();
    let stop = release.clone();
    let control = Object::export(
        &app.executor(),
        scope.context(),
        cancellation,
        move |_, _, _| {
            let stop = stop.clone();
            Box::pin(async move {
                stop.cancelled().await;
                Ok(Effect::read(Wire::Null))
            })
        },
    )
    .unwrap();
    let output = scope
        .call(
            &lock,
            "acquire",
            vec![
                protocol::PathValue::from(root).into_value().unwrap(),
                Wire::Object(control),
            ],
        )
        .await
        .unwrap();
    <Result<()> as ComponentValue>::from_value(output)
        .unwrap()
        .unwrap();
    release.cancel();
    scope
}
#[tokio::test]
async fn revoking_automatic_approval_while_waiting_for_workspace_lock_prevents_file_write()
 {
    tokio::task::LocalSet::new()
        .run_until(async {
            for mode in [
                "yolo",
                "rule",
                "role",
                "permission",
                "permission_deny",
                "capability",
                "owner",
            ] {
                let dir = tempfile::tempdir().unwrap();
                std::fs::write(dir.path().join("a"), "before").unwrap();
                let app = Application::new();
                // 先创建应用根作用域，再安装工具提供者。
                app.start().await.unwrap();
                let attachments =
                    tool_provider::install(&app, dir.path()).await;
                let mut config = AgentSettings::demo();
                if mode == "capability" || mode == "owner" {
                    config.roles[0].tools.retain(|tool| tool != "fs.patch");
                    config.roles[0].capabilities = vec![if mode == "owner" {
                        "mcp.lock".into()
                    } else {
                        "builtin.write".into()
                    }];
                }
                config.external_capabilities = vec!["mcp.lock".into()];
                let directory =
                    capability::Directory::with_external(&[], &config.external_capabilities)
                        .unwrap();
                let tools = Tools::in_application(app.clone()).with_capabilities(directory.clone());
                let _registrations =
                    tools.builtins_with_attachments(attachments).unwrap();
                let script = ScriptedModel(RefCell::new(VecDeque::from([
                    Ok(vec![
                        ModelEvent::Call(ToolCall {
                            id: "write".into(),
                            name: "fs.patch".into(),
                            arguments: json!({
                                "path": "a", "expected": "before", "replacement": "after"
                            }),
                        }),
                        ModelEvent::Finished,
                    ]),
                    Ok(vec![ModelEvent::Text("done".into()), ModelEvent::Finished]),
                ])));
                let client = start_in_application(
                    app.clone(),
                    config,
                    BTreeMap::from([("test".into(), Rc::new(script) as Rc<dyn Model>)]),
                    tools,
                    Journal::memory(),
                    Snapshot::default(),
                )
                .unwrap();
                client.snapshot().await.unwrap();
                let owner = if mode == "owner" {
                    let scope = app
                        .scope("mcp.owner", vec![capability::service::INTERFACE.into()])
                        .await
                        .unwrap();
                    let api = capability::service::CapabilityServiceClient::new(
                        scope.require(capability::service::INTERFACE).await.unwrap(),
                        scope.context(),
                    )
                    .unwrap();
                    let revision = api
                        .register(capability::Definition {
                            name: "mcp.lock".into(),
                            description: "锁中退役".into(),
                            members: vec![capability::Member::Tool("fs.patch".into())],
                        })
                        .await
                        .unwrap()
                        .unwrap();
                    client
                        .command(Command::ApproveCapability {
                            name: "mcp.lock".into(),
                            revision,
                        })
                        .await
                        .unwrap();
                    Some(scope)
                } else {
                    None
                };
                let agent = client
                    .command(Command::CreateAgent {
                        name: "queued".into(),
                        role: "implementer".into(),
                        model: "test".into(),
                        workspace: dir.path().into(),
                    })
                    .await
                    .unwrap();
                let scope = hold_workspace(&app, dir.path().into()).await;
                let rule = if mode.starts_with("permission") {
                    client
                        .command(Command::ReplacePermissions {
                            scope: ApprovalScope::Agent(agent),
                            rules: vec![permission::Rule {
                                id: "write".into(),
                                tool: "fs.patch".into(),
                                effect: permission::Effect::Allow,
                                condition: None,
                            }],
                        })
                        .await
                        .unwrap()
                } else if mode == "rule" {
                    client
                        .command(Command::AddApprovalRule {
                            scope: ApprovalScope::Agent(agent),
                            tool: "fs.patch".into(),
                            pattern: ".*".into(),
                        })
                        .await
                        .unwrap()
                } else {
                    client
                        .command(Command::SetYolo {
                            scope: ApprovalScope::Agent(agent),
                            enabled: true,
                        })
                        .await
                        .unwrap()
                };
                let task = client
                    .command(Command::SendMessage {
                        agent,
                        text: "queued patch".into(),
                        blocks: vec![],
                    })
                    .await
                    .unwrap();
                wait(&client, |s| {
                    s.tools.iter().any(|t| t.run > 0 && t.approval.is_some())
                })
                .await;

                let command = match mode {
                    "permission" | "permission_deny" => Command::ReplacePermissions {
                        scope: ApprovalScope::Agent(agent),
                        rules: if mode == "permission" {
                            vec![]
                        } else {
                            vec![permission::Rule {
                                id: "write-denied".into(),
                                tool: "fs.patch".into(),
                                effect: permission::Effect::Deny,
                                condition: None,
                            }]
                        },
                    },
                    "rule" => Command::RemoveApprovalRule {
                        scope: ApprovalScope::Agent(agent),
                        id: rule,
                    },
                    "role" | "capability" => {
                        let mut role =
                            client.snapshot().await.unwrap().roles["implementer"].clone();
                        if mode == "capability" {
                            role.capabilities.clear();
                        } else {
                            role.write = false;
                        }
                        Command::UpdateRole(role)
                    }
                    _ => Command::SetYolo {
                        scope: ApprovalScope::Agent(agent),
                        enabled: false,
                    },
                };
                if let Some(owner) = owner {
                    owner.close().await.unwrap();
                } else {
                    client.command(command).await.unwrap();
                }
                scope.close().await.unwrap();
                let snapshot = wait(&client, |s| {
                    s.turns[&task].execution.state == TaskState::Completed
                })
                .await;
                assert_eq!(
                    std::fs::read_to_string(dir.path().join("a")).unwrap(),
                    "before"
                );
                assert!(snapshot.tools.iter().any(
                    |t| matches!(&t.error, Some(Error::PermissionRejected(
                        permission::PermissionDenied { kind, .. }
                    )) if *kind == if mode == "role" {
                        permission::DenialKind::HardBoundary
                    } else if mode == "permission_deny" {
                        permission::DenialKind::FieldRule
                    } else {
                        permission::DenialKind::Stale
                    }
                    )
                ));
                client.shutdown().await.unwrap();
                app.shutdown().await.unwrap();
            }
        })
        .await;
}
