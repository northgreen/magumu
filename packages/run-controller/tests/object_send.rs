//! 统一发信入口沿真实 Actor/core 执行，并保留旧动作权限边界。
use magumu_run_controller::*;
use serde_json::json;
use std::{collections::BTreeMap, rc::Rc};
#[allow(dead_code)]
#[path = "mail_delivery/support.rs"]
mod support;
use support::*;

/// replace 明确隔离 Object 默认能力，验证只有 Agent 发信权的角色。
fn agent_only_config() -> AgentSettings {
    let mut config = AgentSettings::parse(
        &json!({
            "providers": [],
            "roles": [
                {
                    "name": "sender",
                    "mode": "replace",
                    "system_prompt": "发送者",
                    "tools": ["agent.send"]
                },
                {
                    "name": "receiver",
                    "mode": "replace",
                    "system_prompt": "接收者",
                    "tools": ["agent.send"]
                }
            ]
        })
        .to_string(),
    )
    .unwrap();
    config.context_limit = 1_000_000;
    config.resources.filesystem_floor_bytes =
        std::num::NonZeroU64::new(1 << 20).unwrap();
    config
}

#[tokio::test]
async fn agent_only_role_sends_mail_through_typed_target() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let receiver_model = ProbeModel::plain(false);
            let target = Rc::new(std::cell::Cell::new(0));
            let destination = target.clone();
            let sender_model = ProbeModel::new(false, move |request, index| {
                assert!(!request.tools.iter().any(|tool| {
                    matches!(tool.name.as_str(), "agent.send" | "agent.ask")
                }));
                let send = request
                    .tools
                    .iter()
                    .find(|tool| tool.name == "send")
                    .unwrap();
                let branches = send.input["oneOf"].as_array().unwrap();
                assert_eq!(branches.len(), 1);
                assert_eq!(
                    branches[0]["properties"]["target"]["properties"]
                        ["kind"]["const"],
                    "Agent"
                );
                if index == 0 {
                    vec![call(
                        "send",
                        json!({
                            "target": {
                                "kind": "Agent",
                                "id": destination.get()
                            },
                            "text": "typed-target-evidence"
                        }),
                    )]
                } else {
                    vec![ModelEvent::Text("已发送".into())]
                }
            });
            let client = start_client(
                agent_only_config(),
                BTreeMap::from([
                    (
                        "sender-model".into(),
                        sender_model.clone() as Rc<dyn Model>,
                    ),
                    (
                        "receiver-model".into(),
                        receiver_model as Rc<dyn Model>,
                    ),
                ]),
                Journal::memory(),
                Snapshot::default(),
            );
            let sender =
                add(&client, "sender", "sender-model", root.path()).await;
            let receiver =
                add(&client, "receiver", "receiver-model", root.path()).await;
            target.set(receiver);
            client
                .command(Command::SendMessage {
                    agent: sender,
                    text: "发信".into(),
                    blocks: vec![],
                })
                .await
                .unwrap();
            let snapshot =
                wait(&client, |snapshot| done(snapshot, sender)).await;
            let run = snapshot
                .runs
                .values()
                .find(|run| run.agent == sender)
                .unwrap();
            assert_eq!(run.state, RunState::Completed);
            assert_eq!(sender_model.requests.borrow().len(), 2);
            assert!(snapshot.mail.iter().any(|mail| {
                mail.from == sender
                    && mail.to == receiver
                    && mail.text == "typed-target-evidence"
            }));
            let session = &snapshot.sessions[&snapshot.agents[&sender].session];
            assert!(
                session
                    .messages
                    .iter()
                    .flat_map(|message| &message.calls)
                    .any(|call| call.name == "send")
            );
            client.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn agent_only_role_cannot_expand_send_to_user() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let model = ProbeModel::new(false, |_, index| {
                if index == 0 {
                    vec![call(
                        "send",
                        json!({
                            "target": {"kind": "User"},
                            "text": "越界提问"
                        }),
                    )]
                } else {
                    vec![ModelEvent::Text("拒绝后结束".into())]
                }
            });
            let client = start_client(
                agent_only_config(),
                BTreeMap::from([("test".into(), model as Rc<dyn Model>)]),
                Journal::memory(),
                Snapshot::default(),
            );
            let agent = add(&client, "sender", "test", root.path()).await;
            client
                .command(Command::SendMessage {
                    agent,
                    text: "测试目标边界".into(),
                    blocks: vec![],
                })
                .await
                .unwrap();
            let snapshot =
                wait(&client, |snapshot| done(snapshot, agent)).await;
            assert!(snapshot.mail.is_empty());
            let session = &snapshot.sessions[&snapshot.agents[&agent].session];
            assert!(
                session
                    .messages
                    .iter()
                    .filter(|message| message.role == "tool")
                    .any(|message| message.content.contains("false"))
            );
            client.shutdown().await.unwrap();
        })
        .await;
}
