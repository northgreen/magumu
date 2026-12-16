use super::*;

#[tokio::test]
async fn destroy_waits_for_tool_cleanup_and_commits_resource_release() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let probe = DrainingModel::new();
            let tools = Tools::default();
            let _registration = tools
                .register(
                    ToolSpec {
                        name: "test.effect".into(),
                        description: "local cleanup gate".into(),
                        input: serde_json::json!({"type": "object"}),
                        output: serde_json::json!({"type": "object"}),
                        generation: 0,
                        permission: Permission::Read,
                        parallel: false,
                        default_policy: None,
                    },
                    DrainingTool(probe.clone()),
                )
                .unwrap();
            let model = ProbeModel::new(false, |_, index| {
                if index == 0 {
                    vec![ModelEvent::Call(ToolCall {
                        id: "cleanup-gate".into(),
                        name: "test.effect".into(),
                        arguments: serde_json::json!({}),
                    })]
                } else {
                    vec![]
                }
            });
            let client = start(
                config(),
                BTreeMap::from([("test".into(), model as Rc<dyn Model>)]),
                tools,
                Journal::memory(),
                Snapshot::default(),
            )
            .unwrap()
            .client;
            let agent = add(&client, "sender", "test", root.path()).await;
            message(&client, agent, "hold-tool").await;
            notified(&probe.entered).await;
            let request = client.clone();
            let destroy = tokio::task::spawn_local(async move {
                request.command(Command::DestroyAgent { agent }).await
            });
            notified(&probe.cancelling).await;
            assert!(!destroy.is_finished());
            assert!(
                client.snapshot().await.unwrap().agents.contains_key(&agent)
            );
            probe.release.notify_one();
            assert_eq!(destroy.await.unwrap().unwrap(), agent);
            assert!(probe.cleaned.get());
            let snapshot = client.durable_snapshot().await.unwrap();
            assert!(snapshot.retired_agents.contains_key(&agent));
            assert!(
                snapshot
                    .resources
                    .values()
                    .all(|resource| resource.released)
            );
            assert!(
                snapshot.tools.iter().all(|tool| tool.finished_ms.is_some())
            );
            client.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn stop_waits_for_internal_subdomain_cleanup() {
    retire_with_internal_subdomain(false).await;
}

#[tokio::test]
async fn destroy_waits_for_internal_subdomain_cleanup() {
    retire_with_internal_subdomain(true).await;
}

async fn retire_with_internal_subdomain(destroy: bool) {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let child = DrainingModel::new();
            let parent = ProbeModel::new(false, |_, index| {
                if index == 0 {
                    vec![ModelEvent::Call(ToolCall {
                        id: "internal-child".into(),
                        name: "subagent".into(),
                        arguments: serde_json::json!({
                            "role": "receiver", "model": "child", "tools": [],
                            "prompt": "hold-internal-child",
                        }),
                    })]
                } else {
                    vec![]
                }
            });
            let mut settings = config();
            settings.roles[0].tools.push("subagent".into());
            let client = start_client(
                settings,
                BTreeMap::from([
                    ("parent".into(), parent as Rc<dyn Model>),
                    ("child".into(), child.clone() as Rc<dyn Model>),
                ]),
                Journal::memory(),
                Snapshot::default(),
            );
            let agent = add(&client, "sender", "parent", root.path()).await;
            client
                .command(Command::SetYolo {
                    scope: ApprovalScope::Workspace,
                    enabled: true,
                })
                .await
                .unwrap();
            message(&client, agent, "spawn-child").await;
            notified(&child.entered).await;
            let request = client.clone();
            let retiring = tokio::task::spawn_local(async move {
                let command = if destroy {
                    Command::DestroyAgent { agent }
                } else {
                    Command::SetAgentEnabled {
                        agent,
                        enabled: false,
                    }
                };
                request.command(command).await
            });
            notified(&child.cancelling).await;
            assert!(!retiring.is_finished());
            child.release.notify_one();
            assert_eq!(retiring.await.unwrap().unwrap(), agent);
            assert!(child.cleaned.get());
            let snapshot = client.durable_snapshot().await.unwrap();
            assert_eq!(snapshot.retired_agents.contains_key(&agent), destroy);
            assert!(!snapshot.subagents.is_empty());
            assert!(snapshot.subagents.values().all(|domain| domain.drained));
            assert!(
                snapshot
                    .resources
                    .values()
                    .all(|resource| resource.released)
            );
            assert!(snapshot.runs.values().all(|run| matches!(
                run.state,
                RunState::Cancelled | RunState::Completed | RunState::Failed
            )));
            client.shutdown().await.unwrap();
        })
        .await;
}
