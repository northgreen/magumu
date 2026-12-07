//! 无正文失败生成仍保留助手调用与拒绝回执的原始配对。
use super::*;
use crate::*;
use proptest::prelude::*;
use std::{cell::Cell, collections::BTreeMap, time::Duration};
use tokio::sync::mpsc;

#[derive(Clone, Copy)]
enum Failure {
    Length,
    Transport,
}
struct CallOnlyModel {
    call: ToolCall,
    failure: Failure,
}
impl Model for CallOnlyModel {
    fn generate(
        &self,
        _: ModelRequest,
        events: mpsc::Sender<ModelEvent>,
        _: tokio_util::sync::CancellationToken,
    ) -> LocalFuture<Result<()>> {
        let call = self.call.clone();
        let failure = self.failure;
        Box::pin(async move {
            events
                .send(ModelEvent::Call(call))
                .await
                .map_err(|_| Error::Interrupted)?;
            match failure {
                Failure::Length => events
                    .send(ModelEvent::End(ModelFinish {
                        reason: StopReason::Length,
                        raw_reason: Some("length".into()),
                    }))
                    .await
                    .map_err(|_| Error::Interrupted),
                Failure::Transport => Err(Error::ModelTransport {
                    phase: ModelTimeoutPhase::ResponseBody,
                }),
            }
        })
    }
}
struct CountEffects(Rc<Cell<usize>>);
impl Tool for CountEffects {
    fn execute(
        &self,
        _: ToolContext,
        _: serde_json::Value,
    ) -> LocalFuture<Result<serde_json::Value>> {
        let effects = self.0.clone();
        Box::pin(async move {
            effects.set(effects.get() + 1);
            Ok(serde_json::json!({}))
        })
    }
}

fn assert_pair(snapshot: &Snapshot, agent: Id, call: &ToolCall) {
    let messages =
        &snapshot.sessions[&snapshot.agents[&agent].session].messages;
    let assistant = messages
        .iter()
        .position(|message| {
            message.role == "assistant"
                && message.calls.iter().any(|saved| saved.id == call.id)
        })
        .expect("Journal必须保留无正文助手调用");
    let message = &messages[assistant];
    assert!(message.content.is_empty());
    assert_eq!(message.calls.len(), 1);
    assert_eq!(message.calls[0].name, call.name);
    assert_eq!(message.calls[0].arguments, call.arguments);
    let replies = messages
        .iter()
        .enumerate()
        .filter(|(_, message)| {
            message.role == "tool" && message.call_id.as_ref() == Some(&call.id)
        })
        .collect::<Vec<_>>();
    assert_eq!(replies.len(), 1);
    assert!(replies[0].0 > assistant);
    let output: serde_json::Value =
        serde_json::from_str(&replies[0].1.content).unwrap();
    assert_eq!(output["ok"], false);
    assert!(output["error"].is_object());
    assert_eq!(message.run, replies[0].1.run);
}

async fn scenario(id: String, failure: Failure) {
    let root = tempfile::tempdir().unwrap();
    let journal = root.path().join("history.jsonl");
    let (storage, snapshot) = Journal::open(&journal).unwrap();
    let effects = Rc::new(Cell::new(0));
    let tools = Tools::default();
    let registration = tools
        .register(
            ToolSpec {
                default_policy: None,
                name: "test.effects".into(),
                description: "count accepted side effects".into(),
                input: serde_json::json!({"type": "object"}),
                output: serde_json::json!({"type": "object"}),
                generation: 0,
                permission: Permission::Read,
                parallel: true,
            },
            CountEffects(effects.clone()),
        )
        .unwrap();
    let call = ToolCall {
        id,
        name: "test.effects".into(),
        arguments: serde_json::json!({}),
    };
    let mut config = config::AgentSettings::demo();
    config
        .roles
        .iter_mut()
        .find(|role| role.name == "reviewer")
        .unwrap()
        .tools
        .push(call.name.clone());
    let client = start(
        config,
        BTreeMap::from([(
            "test".into(),
            Rc::new(CallOnlyModel {
                call: call.clone(),
                failure,
            }) as Rc<dyn Model>,
        )]),
        tools,
        storage,
        snapshot,
    )
    .unwrap()
    .client;
    let agent = client
        .command(Command::CreateAgent {
            name: "pairing".into(),
            role: "reviewer".into(),
            model: "test".into(),
            workspace: root.path().into(),
        })
        .await
        .unwrap();
    let turn = client
        .command(Command::SendMessage {
            agent,
            text: "inspect failed generation pairing".into(),
            blocks: vec![],
        })
        .await
        .unwrap();
    let snapshot = tokio::time::timeout(Duration::from_secs(5), async {
        let mut events = client.subscribe();
        loop {
            let snapshot = client.snapshot().await.unwrap();
            if snapshot.turns[&turn].execution.state == TaskState::Failed {
                break snapshot;
            }
            events.recv().await.unwrap();
        }
    })
    .await
    .unwrap();
    assert_pair(&snapshot, agent, &call);
    assert_eq!(effects.get(), 0);
    let run = snapshot.runs.values().next().unwrap();
    match failure {
        Failure::Length => {
            assert!(matches!(run.error, Some(Error::ModelIncomplete { .. })));
        }
        Failure::Transport => {
            assert!(matches!(run.error, Some(Error::ModelTransport { .. })));
        }
    }
    client.shutdown().await.unwrap();
    let (storage, recovered) = Journal::open(&journal).unwrap();
    assert_pair(&recovered, agent, &call);
    assert_eq!(effects.get(), 0);
    drop(storage);
    drop(registration);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(4))]
    #[test]
    fn call_only_failures_keep_journal_pairing(id in "[a-z]{1,24}") {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all().build().unwrap();
        runtime.block_on(tokio::task::LocalSet::new().run_until(async {
            for failure in [Failure::Length, Failure::Transport] {
                scenario(id.clone(), failure).await;
            }
        }));
    }
}
