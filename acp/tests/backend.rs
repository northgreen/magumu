//! 独立stdio假Agent经真实执行后端进入Task/Run；模型目录为空。
#![cfg(unix)]
use magumu_agent::*;
use std::{collections::BTreeMap, time::Duration};

#[tokio::test]
async fn external_agent_runs_without_models_and_denies_unknown_permissions() {
    tokio::task::LocalSet::new()
        .run_until(async {
            tokio::time::timeout(Duration::from_secs(30), scenario("normal", false))
                .await
                .unwrap();
        })
        .await;
}

#[tokio::test]
async fn external_agent_cancel_resolves_permission_and_reaps_process() {
    tokio::task::LocalSet::new()
        .run_until(async {
            tokio::time::timeout(Duration::from_secs(30), scenario("normal", true))
                .await
                .unwrap();
        })
        .await;
}

#[tokio::test]
async fn external_agent_crash_is_not_replayed() {
    tokio::task::LocalSet::new()
        .run_until(async {
            tokio::time::timeout(Duration::from_secs(30), scenario("crash", false))
                .await
                .unwrap();
        })
        .await;
}

#[tokio::test]
async fn root_retirement_drains_external_pending_permission() {
    tokio::task::LocalSet::new()
        .run_until(async {
            tokio::time::timeout(Duration::from_secs(20), scenario("shutdown", true))
                .await
                .unwrap();
        })
        .await;
}

#[tokio::test]
async fn external_stdout_and_foreign_session_attacks_fail_closed() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for mode in ["oversize", "pollute", "bad_jsonrpc", "foreign"] {
                tokio::time::timeout(Duration::from_secs(20), scenario(mode, false))
                    .await
                    .unwrap_or_else(|_| panic!("external attack did not drain: {mode}"));
            }
        })
        .await;
}

async fn scenario(mode: &str, cancel: bool) {
    let root = tempfile::tempdir().unwrap();
    let application = Application::new();
    application.start().await.unwrap();
    let tools = Tools::in_application(application.clone());
    let mut config = Config::demo();
    if cancel {
        let role = config
            .agent
            .roles
            .iter_mut()
            .find(|role| role.name == "implementer")
            .unwrap();
        role.tools.push("acp.bridge".into());
        role.execute = true;
    }
    let definition = external::ExternalAgent {
        program: "/usr/bin/python3".into(),
        args: vec![
            format!("{}/tests/fake_agent.py", env!("CARGO_MANIFEST_DIR")),
            root.path().to_str().unwrap().into(),
            mode.into(),
        ],
        env: BTreeMap::new(),
    };
    let client = start_in_application(
        application.clone(),
        config,
        BTreeMap::new(),
        tools,
        Journal::memory(),
        Snapshot::default(),
    )
    .unwrap();
    client.snapshot().await.unwrap();
    magumu_acp::backend::install(&application, &BTreeMap::from([("fake".into(), definition)]))
        .await
        .unwrap();
    let agent = client
        .command(Command::CreateExternalAgent {
            name: "external".into(),
            role: "implementer".into(),
            backend: "fake".into(),
            workspace: root.path().into(),
        })
        .await
        .unwrap();
    let task = client
        .command(Command::CreateTask {
            title: "external real task".into(),
            acceptance: "remote reported".into(),
            parent: None,
            dependencies: vec![],
        })
        .await
        .unwrap();
    let mut events = client.subscribe();
    client
        .command(Command::Assign {
            task,
            agent,
            revision: 0,
        })
        .await
        .unwrap();
    let mut cancelled = false;
    let snapshot = loop {
        let snapshot = client.snapshot().await.unwrap();
        let execution = &snapshot.tasks[&task];
        if cancel && !cancelled && execution.state == TaskState::AwaitingInput {
            if mode == "shutdown" {
                application.shutdown().await.unwrap();
                assert_eq!(application.executor().live_endpoints(), 0);
                return;
            }
            client
                .command(Command::CancelCurrent { agent })
                .await
                .unwrap();
            cancelled = true;
        }
        if matches!(
            execution.state,
            TaskState::AwaitingReview | TaskState::Failed | TaskState::Cancelled
        ) {
            break snapshot;
        }
        let _ = events.recv().await;
    };
    assert_eq!(snapshot.runs.len(), 1);
    let run = snapshot.runs.values().next().unwrap();
    assert!(
        run.requests.is_empty(),
        "ACP must not fabricate Model.generate"
    );
    if mode != "normal" {
        assert_eq!(snapshot.tasks[&task].state, TaskState::Failed);
    } else if cancel {
        assert_eq!(
            snapshot.tasks[&task].state,
            TaskState::Cancelled,
            "audit={:?}, interactions={:?}",
            snapshot.approval.audit,
            snapshot.interactions
        );
    } else {
        assert_eq!(snapshot.tasks[&task].state, TaskState::AwaitingReview);
        assert!(run.text.contains("remote-finished"));
        assert!(
            snapshot
                .tools
                .iter()
                .any(|tool| tool.state.starts_with("remote_reported:"))
        );
        let outcome: serde_json::Value =
            serde_json::from_slice(&std::fs::read(root.path().join("permission-outcome")).unwrap())
                .unwrap();
        assert_eq!(outcome["optionId"], "deny");
    }
    assert!(snapshot.agents[&agent].current.is_none());
    #[cfg(unix)]
    {
        let pid: i32 = std::fs::read_to_string(root.path().join("remote-pid"))
            .unwrap()
            .parse()
            .unwrap();
        assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
    }
    client.shutdown().await.unwrap();
    if application.shutdown().await.is_err() {
        for status in application.runtime().status().await.unwrap().fibers {
            eprintln!(
                "{} {:?} {:?} {:?}",
                status.name, status.state, status.error, status.blockers
            );
        }
        panic!("shutdown failed");
    }
    assert_eq!(application.executor().live_endpoints(), 0);
}
