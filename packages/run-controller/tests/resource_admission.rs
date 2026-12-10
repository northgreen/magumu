//! 真实statvfs低于配置保底时的人工确认、YOLO边界与取消。
use magumu_run_controller::*;
use serde_json::json;
#[path = "../../test-support/tool_provider.rs"]
mod tool_provider;
use std::{
    cell::RefCell,
    collections::{BTreeMap, VecDeque},
    num::NonZeroU64,
    rc::Rc,
    time::Duration,
};

async fn wait(
    client: &Client,
    predicate: impl Fn(&Snapshot) -> bool,
) -> Snapshot {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let snapshot = client.snapshot().await.unwrap();
            if predicate(&snapshot) {
                return snapshot;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap()
}
#[tokio::test(flavor = "current_thread")]
async fn low_capacity_asks_despite_yolo_and_single_call_approval_is_durable() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for answer in [
                "allow_once",
                "allow",
                "y",
                "yes",
                "deny",
                "n",
                "no",
                "cancel",
            ] {
                scenario(answer).await;
            }
        })
        .await;
}
async fn scenario(answer: &str) {
    let root = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let (journal, recovered) =
        Journal::open(&state.path().join("journal")).unwrap();
    let application = Application::new();
    // 先创建应用根作用域，再安装工具提供者。
    application.start().await.unwrap();
    tool_provider::install(&application, root.path()).await;
    let tools = Tools::in_application(application.clone());
    let store = AttachmentStore::new(root.path().join("attachments"));
    let _registered = tools.builtins_with_attachments(store).unwrap();
    let model: Rc<dyn Model> = Rc::new(ScriptedModel(RefCell::new(
        VecDeque::from([
            Ok(vec![
                ModelEvent::Call(ToolCall {
                    id: "risk-write".into(),
                    name: "fs.patch".into(),
                    arguments: json!({
                        "path": "proof", "expected": "", "replacement": "approved",
                    }),
                }),
                ModelEvent::Finished,
            ]),
            Ok(vec![
                ModelEvent::Call(ToolCall {
                    id: "resource-complete".into(),
                    name: "task_complete".into(),
                    arguments: json!({"summary": "done"}),
                }),
                ModelEvent::Finished,
            ]),
        ]),
    )));
    let mut config = AgentSettings::demo();
    config.resources.filesystem_floor_bytes =
        NonZeroU64::new(u64::MAX).unwrap();
    config.roles[0].confirm_write = false;
    let client = start_in_application(
        application.clone(),
        config,
        BTreeMap::from([("test".into(), model)]),
        tools,
        journal,
        recovered,
    )
    .unwrap()
    .client;
    let agent = client
        .command(Command::CreateAgent {
            name: "resource-risk".into(),
            role: "implementer".into(),
            model: "test".into(),
            workspace: root.path().into(),
        })
        .await
        .unwrap();
    client
        .command(Command::SetYolo {
            scope: ApprovalScope::Agent(agent),
            enabled: true,
        })
        .await
        .unwrap();
    let task = client
        .command(Command::CreateTask {
            title: "resource-risk".into(),
            acceptance: "explicit user decision".into(),
            parent: None,
            dependencies: vec![],
        })
        .await
        .unwrap();
    client
        .command(Command::Assign {
            task,
            agent,
            revision: 0,
        })
        .await
        .unwrap();
    let pending = wait(&client, |snapshot| {
        snapshot.interactions.values().any(|interaction| {
            interaction.answer.is_none() && !interaction.expired
        })
    })
    .await;
    assert!(!root.path().join("proof").exists());
    let tool = pending
        .tools
        .iter()
        .find(|tool| tool.id == "risk-write")
        .unwrap();
    assert_eq!(tool.state, "awaiting_resource");
    assert_eq!(tool.finished_ms, None);
    assert_eq!(tool.output, None);
    assert_eq!(tool.error, None);
    let interaction = pending.interactions.values().next().unwrap();
    match &interaction.kind {
        InteractionKind::Question { question, options } => {
            assert!(question.contains("低于保底"));
            assert!(options.iter().any(|option| option == "allow_once"));
        }
        _ => panic!("低空间必须显示独立风险Question"),
    }
    assert!(
        pending
            .resources
            .values()
            .next()
            .unwrap()
            .global_disk
            .filesystem_available_bytes
            .iter()
            .all(Option::is_some)
    );
    if answer == "cancel" {
        client
            .command(Command::Cancel {
                task,
                revision: pending.tasks[&task].revision,
                cascade: false,
            })
            .await
            .unwrap();
        wait(&client, |snapshot| {
            snapshot.tasks[&task].state == TaskState::Cancelled
        })
        .await;
    } else {
        for invalid in ["cancel", "arbitrary answer", "", "YES"] {
            let result = client
                .command(Command::Answer {
                    interaction: interaction.id,
                    answer: invalid.into(),
                })
                .await;
            assert!(matches!(result, Err(Error::InvalidArguments(_))));
            let snapshot = client.snapshot().await.unwrap();
            let still_pending = &snapshot.interactions[&interaction.id];
            assert!(still_pending.answer.is_none());
            assert!(!still_pending.expired);
            assert!(!root.path().join("proof").exists());
        }
        client
            .command(Command::Answer {
                interaction: interaction.id,
                answer: answer.into(),
            })
            .await
            .unwrap();
        wait(&client, |snapshot| {
            snapshot.tasks[&task].state == TaskState::AwaitingReview
        })
        .await;
    }
    let approved = matches!(answer, "allow_once" | "allow" | "y" | "yes");
    assert_eq!(root.path().join("proof").exists(), approved);
    if approved {
        assert_eq!(
            std::fs::read_to_string(root.path().join("proof")).unwrap(),
            "approved"
        );
    }
    client.shutdown().await.unwrap();
    application.shutdown().await.unwrap();
    assert_eq!(application.executor().live_endpoints(), 0);
    let (_journal, recovered) =
        Journal::open(&state.path().join("journal")).unwrap();
    assert!(recovered.resources.values().all(|status| status.released));
    if answer != "cancel" {
        assert_eq!(
            recovered
                .interactions
                .values()
                .next()
                .unwrap()
                .answer
                .as_deref(),
            Some(if approved { "allow_once" } else { "deny" })
        );
    }
}
