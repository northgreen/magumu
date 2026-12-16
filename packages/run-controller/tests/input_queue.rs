//! 临时 Journal 与受控延迟模型上的 Actor 输入竞态回归。
#[path = "../../test-support/tool_provider.rs"]
mod tool_provider;
use magumu_run_controller::*;
use magumu_session_api::components::withdrawn_draft::{
    INTERFACE, WithdrawnDraftQueryClient,
};
use proptest::prelude::*;
use std::{cell::RefCell, collections::BTreeMap, rc::Rc, time::Duration};
use tokio_util::sync::CancellationToken;

struct Delayed {
    tool_boundary: bool,
    entered: Rc<tokio::sync::Notify>,
    cancel_seen: Rc<tokio::sync::Notify>,
    drain_release: Rc<tokio::sync::Notify>,
    requests: Rc<RefCell<Vec<ModelRequest>>>,
}
impl Model for Delayed {
    fn generate(
        &self,
        request: ModelRequest,
        events: tokio::sync::mpsc::Sender<ModelEvent>,
        cancel: CancellationToken,
    ) -> LocalFuture<Result<()>> {
        let first = self.requests.borrow().is_empty();
        self.requests.borrow_mut().push(request);
        let entered = self.entered.clone();
        let cancel_seen = self.cancel_seen.clone();
        let drain_release = self.drain_release.clone();
        let tool_boundary = self.tool_boundary;
        Box::pin(async move {
            if first && !tool_boundary {
                events
                    .send(ModelEvent::Text("完成".into()))
                    .await
                    .map_err(|_| Error::Cancelled)?;
                entered.notify_one();
                cancel.cancelled().await;
                cancel_seen.notify_one();
                drain_release.notified().await;
                return Err(Error::Cancelled);
            }
            if first && tool_boundary {
                events
                    .send(ModelEvent::Call(ToolCall {
                        id: "read-boundary".into(),
                        name: "fs.list".into(),
                        arguments: serde_json::json!({"path": "."}),
                    }))
                    .await
                    .map_err(|_| Error::Cancelled)?;
                return events
                    .send(ModelEvent::Finished)
                    .await
                    .map_err(|_| Error::Cancelled);
            }
            events
                .send(ModelEvent::Text("完成".into()))
                .await
                .map_err(|_| Error::Cancelled)?;
            events
                .send(ModelEvent::Finished)
                .await
                .map_err(|_| Error::Cancelled)
        })
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(4))]
    #[test]
    fn fifo_terminal_transfer_lifo_withdraw_and_stable_edit(
        prefix in "[a-z一-龥]{1,20}", count in 2usize..6,
        digest in "[a-f0-9]{64}",
    ) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all().build().unwrap();
        runtime.block_on(tokio::task::LocalSet::new().run_until(
            async {
                tokio::time::timeout(Duration::from_secs(20), async {
                    scenario(prefix.clone(), count, digest.clone(), false).await;
                    scenario(prefix, count, digest, true).await;
                }).await.expect("输入场景须在 20 秒内排空");
            },
        ));
    }
}

async fn scenario(
    prefix: String,
    count: usize,
    digest: String,
    tool_boundary: bool,
) {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("journal.jsonl");
    let (journal, snapshot) = Journal::open(&path).unwrap();
    let entered = Rc::new(tokio::sync::Notify::new());
    let release = Rc::new(tokio::sync::Notify::new());
    let cancel_seen = Rc::new(tokio::sync::Notify::new());
    let requests = Rc::new(RefCell::new(vec![]));
    let model: Rc<dyn Model> = Rc::new(Delayed {
        tool_boundary,
        entered: entered.clone(),
        cancel_seen: cancel_seen.clone(),
        drain_release: release.clone(),
        requests: requests.clone(),
    });
    let mut config = AgentSettings::demo();
    config.context_limit = 1_000_000;
    let app = Application::new();
    // 先创建应用根作用域，再安装工具提供者。
    app.start().await.unwrap();
    if tool_boundary {
        tool_provider::install_with_gate(
            &app,
            root.path(),
            entered.clone(),
            release.clone(),
        )
        .await;
    }
    let tools = Tools::in_application(app.clone());
    let _builtins = tools
        .builtins_with_attachments(AttachmentStore::new(
            root.path().join("attachments"),
        ))
        .unwrap();
    let (session, hold) = start_for_initialization(
        app.clone(),
        config,
        BTreeMap::from([("test".into(), model)]),
        tools,
        journal,
        snapshot,
        None,
    )
    .unwrap();
    let client = session.client;
    let agent = client
        .command(Command::CreateAgent {
            name: "输入验证".into(),
            role: "implementer".into(),
            model: "test".into(),
            workspace: root.path().into(),
        })
        .await
        .unwrap();
    let send = |text: String| Command::SendMessage {
        agent,
        text,
        blocks: vec![ContentBlock::Text {
            text: format!("{prefix}附件"),
        }],
    };
    let image = ImageRef {
        digest,
        source: prefix.clone(),
        mime: "image/png".into(),
        width: 1,
        height: 1,
        bytes: 70,
    };
    let scope = app
        .scope("input-query", vec![INTERFACE.into()])
        .await
        .unwrap();
    let object = scope.require(INTERFACE).await.unwrap();
    let query =
        WithdrawnDraftQueryClient::new(object, scope.context()).unwrap();
    let queued_text = format!("{prefix}队列");
    let queued = client
        .command(Command::SendMessage {
            agent,
            text: queued_text.clone(),
            blocks: vec![ContentBlock::Image {
                image: image.clone(),
            }],
        })
        .await
        .unwrap();
    assert!(matches!(
        query.read(queued).await.unwrap(),
        Err(Error::InvalidTransition(_))
    ));
    let receipt = client
        .command(Command::WithdrawInput {
            agent,
            id: Some(queued),
        })
        .await
        .unwrap();
    assert_eq!(receipt, queued);
    let draft = query.read(receipt).await.unwrap().unwrap();
    assert_eq!(draft.agent, agent);
    assert_eq!(draft.text, queued_text);
    assert_eq!(draft.images, vec![image.clone()]);
    let denied = app.scope("input-query-denied", vec![]).await.unwrap();
    assert!(
        query
            .in_context(denied.context())
            .read(receipt)
            .await
            .is_err()
    );
    denied.close().await.unwrap();

    hold.release().await.unwrap();
    client.command(send(format!("{prefix}主线"))).await.unwrap();
    tokio::time::timeout(Duration::from_secs(10), entered.notified())
        .await
        .unwrap();
    let mut ids = vec![];
    for index in 0..count {
        ids.push(
            client
                .command(send(format!("{prefix}{index}")))
                .await
                .unwrap(),
        );
        if index == 0 && !tool_boundary {
            tokio::time::timeout(
                Duration::from_secs(10),
                cancel_seen.notified(),
            )
            .await
            .unwrap();
        }
    }
    let pending = *ids.last().unwrap();
    assert!(matches!(
        query.read(pending).await.unwrap(),
        Err(Error::InvalidTransition(_))
    ));
    let latest_text = format!("{prefix}撤回前修改");
    let latest_blocks = vec![
        ContentBlock::Image {
            image: image.clone(),
        },
        ContentBlock::Text {
            text: format!("{prefix}附件"),
        },
    ];
    client
        .command(Command::UpdateInput {
            agent,
            id: pending,
            text: latest_text.clone(),
            blocks: latest_blocks.clone(),
        })
        .await
        .unwrap();
    let last = client
        .command(Command::WithdrawInput { agent, id: None })
        .await
        .unwrap();
    assert_eq!(last, pending);
    let draft = query.read(last).await.unwrap().unwrap();
    assert_eq!(draft.agent, agent);
    assert_eq!(draft.text, latest_text);
    assert_eq!(draft.images, vec![image]);
    scope.close().await.unwrap();
    let withdrawn = client.snapshot().await.unwrap();
    let withdrawn = withdrawn
        .interjections
        .iter()
        .find(|item| item.id == last)
        .unwrap();
    assert_eq!(withdrawn.text, latest_text);
    assert_eq!(withdrawn.blocks, latest_blocks);
    assert!(
        client
            .command(Command::WithdrawInput {
                agent,
                id: Some(last),
            })
            .await
            .is_err()
    );
    client
        .command(Command::UpdateInput {
            agent,
            id: ids[0],
            text: format!("{prefix}修改"),
            blocks: vec![],
        })
        .await
        .unwrap();
    let frozen = client.snapshot().await.unwrap();
    assert_eq!(frozen.interjections.len(), count);
    assert_eq!(frozen.turns.len(), 2);
    release.notify_one();
    let mut events = client.subscribe();
    let snapshot = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let snapshot = client.snapshot().await.unwrap();
            if snapshot.agents[&agent].current.is_none()
                && snapshot.agents[&agent].queue.is_empty()
            {
                break snapshot;
            }
            events.recv().await.unwrap();
        }
    })
    .await
    .unwrap();
    let session = snapshot.agents[&agent].session;
    let users = snapshot.sessions[&session]
        .messages
        .iter()
        .filter(|message| message.role == "user")
        .map(|message| message.content.clone())
        .collect::<Vec<_>>();
    let mut expected = vec![format!("{prefix}主线"), format!("{prefix}修改")];
    expected.extend((1..count - 1).map(|index| format!("{prefix}{index}")));
    assert_eq!(users, expected);
    let turn_count = 2;
    assert_eq!(snapshot.turns.len(), turn_count);
    if tool_boundary {
        let tool = snapshot
            .tools
            .iter()
            .find(|tool| tool.name == "fs.list")
            .unwrap();
        assert!(tool.error.is_none());
        assert!(tool.output.as_ref().unwrap()["entries"].is_array());
    }
    assert!(
        client
            .command(Command::UpdateInput {
                agent,
                id: ids[0],
                text: prefix,
                blocks: vec![],
            })
            .await
            .is_err()
    );
    client.shutdown().await.unwrap();
    app.shutdown().await.unwrap();
    let (_, recovered) = Journal::open(&path).unwrap();
    assert_eq!(recovered.turns.len(), turn_count);
    assert_eq!(
        recovered.turns[&queued].execution.state,
        TaskState::Cancelled
    );
    assert_eq!(
        recovered
            .interjections
            .iter()
            .filter(|item| item.withdrawn)
            .count(),
        1
    );
}
