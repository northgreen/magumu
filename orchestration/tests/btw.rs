//! 本地受控模型验证旁路快照、真实读取、反馈和父权限回收。
#[path = "../../test-support/tool_provider.rs"]
mod tool_provider;
use magumu_orchestration::*;
use proptest::prelude::*;
use serde_json::json;
use std::{cell::RefCell, collections::BTreeMap, rc::Rc, time::Duration};
use tokio_util::sync::CancellationToken;

struct ModelState {
    main_entered: Rc<tokio::sync::Notify>,
    release_main: Rc<tokio::sync::Notify>,
    child_entered: Rc<tokio::sync::Notify>,
    requests: RefCell<Vec<ModelRequest>>,
    hold_child: bool,
}
impl Model for ModelState {
    fn generate(
        &self,
        request: ModelRequest,
        events: tokio::sync::mpsc::Sender<ModelEvent>,
        cancel: CancellationToken,
    ) -> LocalFuture<Result<()>> {
        let child = request.tools.iter().any(|tool| tool.name == "btw.parent");
        let child_first = child
            && !self.requests.borrow().iter().any(|request| {
                request.tools.iter().any(|tool| tool.name == "btw.parent")
            });
        self.requests.borrow_mut().push(request);
        let main_entered = self.main_entered.clone();
        let release_main = self.release_main.clone();
        let child_entered = self.child_entered.clone();
        let hold = self.hold_child;
        Box::pin(async move {
            if !child {
                main_entered.notify_one();
                tokio::select! {
                    _ = release_main.notified() => {},
                    _ = cancel.cancelled() => return Err(Error::Cancelled),
                }
            } else {
                child_entered.notify_one();
                if hold {
                    cancel.cancelled().await;
                    return Err(Error::Cancelled);
                }
            }
            if child_first {
                for (id, name, arguments) in [
                    ("read", "fs.read", json!({"path": "evidence"})),
                    ("feedback", "btw.parent", json!({"feedback": "读取完成"})),
                    (
                        "shell",
                        "process.exec",
                        json!({"program": "false", "args": []}),
                    ),
                    ("nested", "subagent", json!({})),
                    ("knowledge", "ctx_memory", json!({"action": "write"})),
                ] {
                    events
                        .send(ModelEvent::Call(ToolCall {
                            id: id.into(),
                            name: name.into(),
                            arguments,
                        }))
                        .await
                        .map_err(|_| Error::Cancelled)?;
                }
            } else {
                events
                    .send(ModelEvent::Text("完成".into()))
                    .await
                    .map_err(|_| Error::Cancelled)?;
            }
            events
                .send(ModelEvent::Finished)
                .await
                .map_err(|_| Error::Cancelled)
        })
    }
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 2, max_shrink_iters: 0, ..ProptestConfig::default()
    })]
    #[test]
    fn isolated_read_feedback_and_parent_reclamation(text in "[a-z一-龥]{1,24}") {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all().build().unwrap();
        runtime.block_on(tokio::task::LocalSet::new().run_until(async {
            tokio::time::timeout(Duration::from_secs(20), async {
                for mode in 0..3 { scenario(text.clone(), mode).await; }
            }).await.expect("btw 整组场景须在 20 秒内回收");
        }));
    }
}

async fn scenario(text: String, mode: usize) {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("evidence"), &text).unwrap();
    let path = root.path().join("journal.jsonl");
    let (journal, snapshot) = Journal::open(&path).unwrap();
    let model = Rc::new(ModelState {
        main_entered: Rc::new(tokio::sync::Notify::new()),
        release_main: Rc::new(tokio::sync::Notify::new()),
        child_entered: Rc::new(tokio::sync::Notify::new()),
        requests: RefCell::new(vec![]),
        hold_child: mode > 0,
    });
    let app = Application::new();
    // 先创建应用根作用域，再安装工具提供者。
    app.start().await.unwrap();
    let attachments = tool_provider::install(&app, root.path()).await;
    let tools = Tools::in_application(app.clone());
    let _builtins = tools.builtins_with_attachments(attachments).unwrap();
    let mut config = AgentSettings::demo();
    config.context_limit = 1_000_000;
    let client = start_in_application(
        app.clone(),
        config,
        BTreeMap::from([("test".into(), model.clone() as Rc<dyn Model>)]),
        tools,
        journal,
        snapshot,
    )
    .unwrap();
    let agent = client
        .command(Command::CreateAgent {
            name: "主线".into(),
            role: "implementer".into(),
            model: "test".into(),
            workspace: root.path().into(),
        })
        .await
        .unwrap();
    client
        .command(Command::SendMessage {
            agent,
            text: text.clone(),
            blocks: vec![],
        })
        .await
        .unwrap();
    tokio::time::timeout(
        Duration::from_secs(10),
        model.main_entered.notified(),
    )
    .await
    .unwrap();
    let run = client
        .command(Command::StartBtw {
            agent,
            text: format!("{text}旁路问题"),
        })
        .await
        .unwrap();
    let entered = tokio::time::timeout(
        Duration::from_secs(3),
        model.child_entered.notified(),
    )
    .await;
    let diagnostic = client.snapshot().await.unwrap();
    assert!(
        entered.is_ok(),
        "child={:?}; notices={:?}; requests={}",
        diagnostic.runs[&run],
        diagnostic.notices,
        model.requests.borrow().len()
    );
    let state = client.snapshot().await.unwrap();
    let domain = &state.subagents[&run];
    assert!(domain.read_only);
    assert!(domain.agent.name.starts_with("btw:"));
    assert_eq!(
        state.agents[&agent].current,
        Some(state.runs[&domain.parent_run].task)
    );
    let child_request = model
        .requests
        .borrow()
        .iter()
        .find(|request| {
            request.tools.iter().any(|tool| tool.name == "btw.parent")
        })
        .unwrap()
        .clone();
    assert!(
        child_request
            .messages
            .iter()
            .any(|message| message.content == text)
    );
    assert!(child_request.tools.iter().all(|tool| {
        tool.permission == Permission::Read
            && !matches!(
                tool.name.as_str(),
                "process.exec" | "subagent" | "ctx_memory" | "ctx_note"
            )
    }));
    if mode == 1 {
        client
            .command(Command::CancelCurrent { agent })
            .await
            .unwrap();
    } else if mode == 2 {
        let mut role = state.roles["implementer"].clone();
        role.tools.clear();
        role.capabilities.clear();
        client.command(Command::UpdateRole(role)).await.unwrap();
    }
    let drained = wait_child(&client, run).await;
    if mode == 0 {
        assert_eq!(drained.runs[&run].state, RunState::Completed);
        let read = drained
            .tools
            .iter()
            .find(|tool| tool.run == run && tool.name == "fs.read")
            .unwrap();
        assert!(read.error.is_none(), "{:?}", read.error);
        assert_eq!(read.output.as_ref().unwrap()["text"], text);
        assert!(drained.mail.iter().any(|mail| {
            mail.to == agent
                && mail.from == domain.agent.id
                && mail.text.contains("读取完成")
        }));
        for name in ["process.exec", "subagent", "ctx_memory"] {
            let tool = drained
                .tools
                .iter()
                .find(|tool| tool.run == run && tool.name == name)
                .expect("拒绝的工具调用也须保留真实终态记录");
            assert!(
                matches!(
                    tool.error,
                    Some(Error::PermissionRejected(_))
                        | Some(Error::PermissionDenied(_))
                ),
                "{name}: {:?}",
                tool.error
            );
        }
    } else {
        assert_eq!(drained.runs[&run].state, RunState::Cancelled);
    }
    model.release_main.notify_one();
    client.shutdown().await.unwrap();
    app.shutdown().await.unwrap();
    let (_, recovered) = Journal::open(&path).unwrap();
    assert!(recovered.subagents[&run].drained);
}

async fn wait_child(client: &Client, run: Id) -> Snapshot {
    let mut events = client.subscribe();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let state = client.snapshot().await.unwrap();
            if state.subagents[&run].drained {
                return state;
            }
            events.recv().await.unwrap();
        }
    })
    .await
    .unwrap()
}
