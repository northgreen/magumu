//! 真实 Worker 的候选超时排空、显式回退与摘要检查点发布。
#[path = "support/budget_fixture.rs"]
mod budget_fixture;

use magumu_context::RUNTIME_RULES;
use magumu_run_controller::runtime_prompt::RuntimePromptExt;
use magumu_run_controller::*;
use std::{cell::RefCell, collections::BTreeMap, rc::Rc, time::Duration};
use tokio_util::sync::CancellationToken;

type Trace = Rc<RefCell<Vec<&'static str>>>;

struct Candidate {
    name: &'static str,
    trace: Trace,
    tokens: Rc<RefCell<Vec<(&'static str, CancellationToken)>>>,
}

impl Model for Candidate {
    fn generate(
        &self,
        request: ModelRequest,
        events: tokio::sync::mpsc::Sender<ModelEvent>,
        cancel: CancellationToken,
    ) -> LocalFuture<Result<()>> {
        let name = self.name;
        let trace = self.trace.clone();
        self.tokens.borrow_mut().push((name, cancel.clone()));
        Box::pin(async move {
            assert!(!cancel.is_cancelled());
            trace.borrow_mut().push(name);
            if name == "first" {
                cancel.cancelled().await;
                trace.borrow_mut().push("first:cancelled");
                tokio::time::sleep(Duration::from_millis(10)).await;
                trace.borrow_mut().push("first:drained");
                return Err(Error::Cancelled);
            }
            assert!(!cancel.is_cancelled());
            let text = if name == "backup" {
                assert!(request.tools.is_empty());
                assert!(
                    request.messages[0]
                        .content
                        .contains("Summarize historical DATA")
                );
                "FALLBACK_SUMMARY"
            } else {
                assert!(
                    request.messages.iter().any(|message| {
                        message.content.contains("FALLBACK_SUMMARY")
                    }),
                    "摘要缺失，候选轨迹：{:?}，消息角色及长度：{:?}",
                    trace.borrow(),
                    request
                        .messages
                        .iter()
                        .map(|message| {
                            (&message.role, message.content.len())
                        })
                        .collect::<Vec<_>>()
                );
                "FINAL_REPLY"
            };
            events
                .send(ModelEvent::Text(text.into()))
                .await
                .map_err(|_| Error::Interrupted)?;
            events
                .send(ModelEvent::Finished)
                .await
                .map_err(|_| Error::Interrupted)?;
            Ok(())
        })
    }
}

#[tokio::test]
async fn compression_timeout_drains_before_fallback_and_publishes_summary() {
    tokio::task::LocalSet::new().run_until(scenario()).await;
}

async fn scenario() {
    let root = tempfile::tempdir().unwrap();
    let mut config = AgentSettings::demo();
    // 本例核验已接受候选的排空；准入保留余量以确保进入真实模型。
    // 短时限配置传递由runtime目标单独覆盖。
    config.compression_timeout_ms = Some(1000);
    config.context_limit = 10000 + RUNTIME_RULES.len();
    config.output_reserve = 1024;
    config.roles[1].system_prompt = "只读审查".into();
    config.roles[1].tools.clear();
    config.summary = magumu_knowledge::TaskModel {
        model: Some("local/first".into()),
        fallback: Some(vec!["local/backup".into()]),
        thinking: None,
    };
    let trace = Trace::default();
    let tokens = Rc::new(RefCell::new(Vec::new()));
    let models = ["first", "backup", "foreground"]
        .into_iter()
        .map(|name| {
            let model = Candidate {
                name,
                trace: trace.clone(),
                tokens: tokens.clone(),
            };
            (format!("local/{name}"), Rc::new(model) as Rc<dyn Model>)
        })
        .collect::<BTreeMap<_, _>>();
    let mut snapshot = Snapshot {
        next_id: 2,
        ..Default::default()
    };
    snapshot.agents.insert(
        1,
        Agent {
            backend: None,
            id: 1,
            name: "reader".into(),
            role: "reviewer".into(),
            model: "local/foreground".into(),
            workspace: root.path().into(),
            session: 2,
            current: None,
            queue: vec![],
            revision: 0,
            enabled: true,
        },
    );
    let mut runtime =
        runtime_prompt::RuntimePrompt::at(std::time::SystemTime::now());
    runtime.provider = "本地组件".into();
    let original = budget_fixture::runtime_history(
        &config,
        root.path(),
        models["local/foreground"].as_ref(),
        &[],
        runtime,
        7,
    );
    snapshot.sessions.insert(
        2,
        Session {
            id: 2,
            messages: original.clone(),
            summaries: vec![],
            context_tokens: 0,
            context_revision: 0,
            recovery: Default::default(),
        },
    );
    let path = root.path().join("journal.jsonl");
    let (journal, _) = Journal::open(&path).unwrap();
    let client = start(config, models, Tools::default(), journal, snapshot)
        .unwrap()
        .client;
    let report = client
        .inspect_context(ContextInspectionRequest {
            agent: 1,
            draft: Some("continue\nobserve fallback publication".into()),
        })
        .await
        .unwrap();
    assert!(report.problem.is_none(), "{:?}", report.problem);
    let measured = report.tokens.unwrap();
    assert!(measured > report.input_budget * 4 / 5);
    assert!(measured <= report.input_budget);
    let raw = report
        .request
        .unwrap()
        .messages
        .into_iter()
        .filter(|message| message.role == "assistant")
        .collect::<Vec<_>>();
    assert_eq!(raw, original);
    let turn = client
        .command(Command::SendMessage {
            agent: 1,
            text: "continue\nobserve fallback publication".into(),
            blocks: vec![],
        })
        .await
        .unwrap();
    let snapshot = tokio::time::timeout(Duration::from_secs(10), async {
        let mut events = client.subscribe();
        loop {
            let snapshot = client.snapshot().await.unwrap();
            if matches!(
                snapshot.turns[&turn].execution.state,
                TaskState::Completed | TaskState::Failed
            ) {
                break snapshot;
            }
            events.recv().await.unwrap();
        }
    })
    .await
    .unwrap();
    assert_eq!(
        snapshot.turns[&turn].execution.state,
        TaskState::Completed,
        "{:?}",
        snapshot.turns[&turn].execution.error
    );
    assert_eq!(
        trace.borrow().as_slice(),
        [
            "first",
            "first:cancelled",
            "first:drained",
            "backup",
            "foreground"
        ]
    );
    let cancellations = tokens
        .borrow()
        .iter()
        .map(|(name, token)| (*name, token.is_cancelled()))
        .collect::<Vec<_>>();
    assert_eq!(
        cancellations,
        [("first", true), ("backup", false), ("foreground", false)]
    );
    let session = &snapshot.sessions[&2];
    assert_eq!(session.summaries.len(), 1);
    assert!(session.summaries[0].text.contains("FALLBACK_SUMMARY"));
    assert_eq!(&session.messages[..original.len()], &original);
    client.shutdown().await.unwrap();
    let (_, restored) = Journal::open(&path).unwrap();
    assert_eq!(
        serde_json::to_value(&restored.sessions[&2].summaries).unwrap(),
        serde_json::to_value(&session.summaries).unwrap(),
    );
}
