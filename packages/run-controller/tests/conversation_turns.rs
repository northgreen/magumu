//! 普通正文沿真实 Actor/Worker/core/Journal 链执行，业务任务目录保持为空。
#[path = "../../test-support/tool_provider.rs"]
mod tool_provider;
use magumu_run_controller::*;
use proptest::prelude::*;
use std::{
    cell::RefCell, collections::BTreeMap, collections::VecDeque, rc::Rc,
};

proptest! {
    #![proptest_config(ProptestConfig::with_cases(8))]
    #[test]
    fn ordinary_tool_turns_preserve_identity_and_raw_text(
        text in "[a-zA-Z一-龥][a-zA-Z0-9 一-龥]{0,96}",
        rounds in 1usize..4,
    ) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all().build().unwrap();
        runtime.block_on(tokio::task::LocalSet::new().run_until(
            scenario(text, rounds, false),
        ));
    }

    #[test]
    fn inherited_role_reads_real_content_and_recovers(
        text in "[a-zA-Z一-龥][a-zA-Z0-9 一-龥]{0,96}",
    ) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all().build().unwrap();
        runtime.block_on(tokio::task::LocalSet::new().run_until(
            scenario(format!("text: {text}"), 1, true),
        ));
    }
}

async fn scenario(text: String, rounds: usize, inherited: bool) {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("evidence"), &text).unwrap();
    let mut script = VecDeque::new();
    for index in 0..rounds {
        script.push_back(Ok(vec![
            ModelEvent::Call(ToolCall {
                id: format!("read-{index}"),
                name: "fs.read".into(),
                arguments: serde_json::json!({"path": "evidence"}),
            }),
            ModelEvent::Finished,
        ]));
        script.push_back(Ok(vec![
            ModelEvent::Text(text.clone()),
            ModelEvent::Finished,
        ]));
    }
    let model: Rc<dyn Model> = Rc::new(ScriptedModel(RefCell::new(script)));
    let app = Application::new();
    // 先创建应用根作用域，再安装工具提供者。
    app.start().await.unwrap();
    let attachments = tool_provider::install(&app, root.path()).await;
    let tools = Tools::in_application(app.clone());
    let _builtins = tools.builtins_with_attachments(attachments).unwrap();
    let path = root.path().join("journal.jsonl");
    let (journal, snapshot) = Journal::open(&path).unwrap();
    let mut config = AgentSettings::demo();
    if inherited {
        config = AgentSettings::parse(
            &serde_json::json!({
                "providers": [],
                "roles": [
                    {"name": "base", "tools": ["fs.patch"]},
                    {"name": "implementer", "extends": "base",
                        "disabled_tools": ["fs.patch"]}
                ]
            })
            .to_string(),
        )
        .unwrap();
        // 保存声明后修改父级，重载须将新读取能力传递给子角色。
        let mut saved = serde_json::to_value(&config).unwrap();
        saved["roles"][0]["tools"] = serde_json::json!(["fs.read", "fs.patch"]);
        config = AgentSettings::parse(&saved.to_string()).unwrap();
    }
    // 固定两次生成的身份测试使用独立窗口，摘要另由上下文测试覆盖。
    config.context_limit = 1_000_000;
    let client = start_in_application(
        app.clone(),
        config,
        BTreeMap::from([("test".into(), model)]),
        tools,
        journal,
        snapshot,
    )
    .unwrap()
    .client;
    let agent = client
        .command(Command::CreateAgent {
            name: "conversation".into(),
            role: "implementer".into(),
            model: "test".into(),
            workspace: root.path().into(),
        })
        .await
        .unwrap();
    let session = client.snapshot().await.unwrap().agents[&agent].session;
    for _ in 0..rounds {
        let turn = client
            .command(Command::SendMessage {
                agent,
                text: text.clone(),
                blocks: vec![],
            })
            .await
            .unwrap();
        let snapshot = wait(&client, turn).await;
        assert!(snapshot.tasks.is_empty());
        let execution = &snapshot.turns[&turn].execution;
        assert_eq!(execution.state, TaskState::Completed);
        let run = &snapshot.runs[&execution.attempts[0]];
        assert_eq!(run.subject, ExecutionSubject::ConversationTurn(turn));
        assert_eq!(run.requests.len(), 2);
        assert!(snapshot.sessions[&session].messages.iter().any(|message| {
            message.run == Some(run.id)
                && message.role == "user"
                && message.content == text
        }));
        assert_eq!(
            snapshot
                .tools
                .iter()
                .filter(|tool| {
                    tool.run == run.id && tool.finished_ms.is_some()
                })
                .count(),
            1
        );
        let tool = snapshot
            .tools
            .iter()
            .find(|tool| tool.run == run.id)
            .unwrap();
        assert!(tool.error.is_none(), "{:?}", tool.error);
        let output = tool.output.as_ref().expect("工具须返回实际读取结果");
        assert_eq!(output["text"], text);
    }
    client.shutdown().await.unwrap();
    app.shutdown().await.unwrap();
    let (_, recovered) = Journal::open(&path).unwrap();
    assert!(recovered.tasks.is_empty());
    assert_eq!(recovered.turns.len(), rounds);
    assert_eq!(recovered.runs.len(), rounds);
}

async fn wait(client: &Client, turn: Id) -> Snapshot {
    let mut events = client.subscribe();
    let started = std::time::Instant::now();
    let mut trace = Vec::new();
    let result =
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                let snapshot = client.snapshot().await.unwrap();
                let state = wait_state(&snapshot, turn);
                if trace.last() != Some(&state) {
                    trace.push(state);
                }
                if snapshot.turns[&turn].execution.state.terminal() {
                    return snapshot;
                }
                events.recv().await.unwrap();
            }
        })
        .await;
    match result {
        Ok(snapshot) => {
            if std::env::var_os("MAGUMU_TEST_TURN_TRACE").is_some() {
                eprintln!(
                    "turn={turn}; elapsed={:?}; trace={trace:?}",
                    started.elapsed(),
                );
            }
            snapshot
        }
        Err(error) => {
            let snapshot = client.snapshot().await.unwrap();
            panic!(
                "{error}: turn={turn}; trace={trace:?}; final={}",
                wait_state(&snapshot, turn),
            );
        }
    }
}

/// 仅在等待失败时报告 Actor 观察轨迹，保留原等待时限。
fn wait_state(snapshot: &Snapshot, turn: Id) -> String {
    format!(
        "execution={:?}; runs={:?}; tools={:?}; interactions={:?}",
        snapshot.turns[&turn].execution,
        snapshot
            .runs
            .values()
            .map(|run| (run.id, &run.state, &run.error, run.requests.len(),))
            .collect::<Vec<_>>(),
        snapshot
            .tools
            .iter()
            .map(|tool| (&tool.name, tool.run, &tool.error, tool.finished_ms,))
            .collect::<Vec<_>>(),
        snapshot
            .interactions
            .values()
            .map(|item| (item.id, &item.answer, item.expired,))
            .collect::<Vec<_>>(),
    )
}
