//! 独立stdio假Agent经真实执行后端进入Task/Run；模型目录为空。
#![cfg(unix)]
mod common;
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
async fn external_clear_replaces_context_and_preserves_archived_history() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let application = Application::new();
            application.start().await.unwrap();
            let client = start_in_application(
                application.clone(),
                Config::demo(),
                BTreeMap::new(),
                Tools::in_application(application.clone()),
                Journal::memory(),
                Snapshot::default(),
            )
            .unwrap();
            client.snapshot().await.unwrap();
            magumu_acp::backend::install_with_module(
                &application,
                &BTreeMap::from([(
                    "clear".into(),
                    external::ExternalAgent {
                        program: "/usr/bin/python3".into(),
                        args: vec![
                            format!("{}/tests/fake_agent.py", env!("CARGO_MANIFEST_DIR")),
                            root.path().to_str().unwrap().into(),
                            "clear".into(),
                        ],
                        env: BTreeMap::new(),
                    },
                )]),
                common::module(),
            )
            .await
            .unwrap();
            let agent = client
                .command(Command::CreateExternalAgent {
                    name: "external".into(),
                    role: "implementer".into(),
                    backend: "clear".into(),
                    workspace: root.path().into(),
                })
                .await
                .unwrap();
            let before = external_clear_task(&client, agent, "OLD_REMOTE_ONLY").await;
            let old = before.agents[&agent].session;
            let new = client
                .command(Command::ClearSession { agent })
                .await
                .unwrap();
            let after = external_clear_task(&client, agent, "NEW_REMOTE_ONLY").await;
            let requests = std::fs::read_to_string(root.path().join("remote-prompts")).unwrap();
            let requests = requests.lines().collect::<Vec<_>>();
            assert_eq!(requests.len(), 2);
            assert!(requests[0].contains("OLD_REMOTE_ONLY"));
            assert!(!requests[1].contains("OLD_REMOTE_ONLY"));
            assert!(requests[1].contains("NEW_REMOTE_ONLY"));
            assert_ne!(old, new);
            assert_eq!(
                after.sessions[&old].messages,
                before.sessions[&old].messages
            );
            assert!(after.resources.values().all(|status| status.released));
            client.shutdown().await.unwrap();
            application.shutdown().await.unwrap();
            assert_eq!(application.executor().live_endpoints(), 0);
        })
        .await;
}

async fn external_clear_task(client: &Client, agent: Id, title: &str) -> Snapshot {
    let task = client
        .command(Command::CreateTask {
            title: title.into(),
            acceptance: "fresh external context".into(),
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
    tokio::time::timeout(Duration::from_secs(15), async {
        let mut events = client.subscribe();
        loop {
            let snapshot = client.snapshot().await.unwrap();
            if snapshot.agents[&agent].current.is_none() {
                assert_eq!(
                    snapshot.tasks[&task].state,
                    TaskState::AwaitingReview,
                    "runs={:?}",
                    snapshot.runs
                );
                break snapshot;
            }
            events.recv().await.unwrap();
        }
    })
    .await
    .unwrap()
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
async fn selected_bridge_pending_answers_preserve_live_authority() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for mode in ["deny", "allow", "revoke"] {
                tokio::time::timeout(Duration::from_secs(20), scenario(mode, true))
                    .await
                    .unwrap();
            }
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
    scenario_process(mode, cancel, false).await;
}

#[tokio::test]
async fn official_sdk_subprocess_full_runs_and_physical_unload_eight_rounds() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for _ in 0..8 {
                for (mode, cancel) in [
                    ("normal", false),
                    ("normal", true),
                    ("deny", true),
                    ("shutdown", true),
                    ("eof", false),
                ] {
                    tokio::time::timeout(
                        Duration::from_secs(30),
                        scenario_process(mode, cancel, true),
                    )
                    .await
                    .unwrap();
                    #[cfg(target_os = "linux")]
                    assert!(
                        !std::fs::read_to_string("/proc/self/maps")
                            .unwrap()
                            .contains("composition-module-")
                    );
                }
            }
        })
        .await;
}

async fn scenario_process(mode: &str, cancel: bool, official: bool) {
    let root = tempfile::tempdir().unwrap();
    let application = Application::new();
    application.start().await.unwrap();
    let attachments = AttachmentStore::new(root.path().join("attachments"));
    module_capabilities::attachments::install(&application, attachments.clone())
        .await
        .unwrap();
    let tools = Tools::in_application(application.clone());
    let mut config = Config::demo();
    if cancel {
        config.agent.capabilities.push(capability::Definition {
            name: "user.acp-test".into(),
            description: "显式ACP权限桥测试".into(),
            members: vec![capability::Member::Tool("acp.bridge".into())],
        });
    }
    if cancel {
        let role = config
            .agent
            .roles
            .iter_mut()
            .find(|role| role.name == "implementer")
            .unwrap();
        role.capabilities.push("user.acp-test".into());
        role.execute = true;
    }
    let (program, args) = if official {
        let executable = std::env::current_exe()
            .unwrap()
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("examples/sdk_peer");
        (
            executable,
            vec![root.path().to_str().unwrap().into(), mode.into()],
        )
    } else {
        (
            "/usr/bin/python3".into(),
            vec![
                format!("{}/tests/fake_agent.py", env!("CARGO_MANIFEST_DIR")),
                root.path().to_str().unwrap().into(),
                mode.into(),
            ],
        )
    };
    let definition = external::ExternalAgent {
        program,
        args,
        env: BTreeMap::new(),
    };
    let journal_path = root.path().join("journal.jsonl");
    let (journal, restored) = Journal::open(&journal_path).unwrap();
    let client = start_in_application(
        application.clone(),
        config,
        BTreeMap::new(),
        tools,
        journal,
        restored,
    )
    .unwrap();
    client.snapshot().await.unwrap();
    magumu_acp::backend::install_with_module(
        &application,
        &BTreeMap::from([("fake".into(), definition)]),
        common::module(),
    )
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
    let blocks = if official {
        let mut png = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgba8(1, 1)
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let image = attachments
            .import(&png.into_inner(), "官方SDK验收".into())
            .unwrap();
        vec![ContentBlock::Image { image }]
    } else {
        vec![]
    };
    let task = client
        .command(Command::CreateTaskWithContent {
            title: "external real task".into(),
            acceptance: "remote reported".into(),
            parent: None,
            dependencies: vec![],
            blocks,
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
            let run = snapshot.runs.values().next().unwrap();
            assert!(run.requests.is_empty());
            assert_eq!(run.tools.len(), 1);
            assert_eq!(run.tools[0].name, "acp.bridge");
            assert_eq!(run.tools[0].generation, 0);
            let interaction = snapshot
                .interactions
                .values()
                .find(|interaction| interaction.run == run.id && !interaction.expired)
                .unwrap();
            if matches!(mode, "deny" | "allow" | "revoke") {
                if mode == "revoke" {
                    let mut role = snapshot.roles["implementer"].clone();
                    role.capabilities.retain(|name| name != "user.acp-test");
                    client.command(Command::UpdateRole(role)).await.unwrap();
                }
                let answer = if mode == "deny" { "deny" } else { "allow" };
                let result = client
                    .command(Command::Answer {
                        interaction: interaction.id,
                        answer: answer.into(),
                    })
                    .await;
                if mode != "revoke" {
                    result.unwrap();
                }
                cancelled = true;
                continue;
            }
            if mode == "shutdown" {
                application.shutdown().await.unwrap();
                assert_eq!(application.executor().live_endpoints(), 0);
                assert_original_recovered(&journal_path);
                assert_reaped(root.path());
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
    if !matches!(mode, "normal" | "allow" | "deny" | "revoke") {
        assert_eq!(snapshot.tasks[&task].state, TaskState::Failed);
    } else if cancel && mode == "normal" {
        assert_eq!(
            snapshot.tasks[&task].state,
            TaskState::Cancelled,
            "audit={:?}, interactions={:?}",
            snapshot.approval.audit,
            snapshot.interactions
        );
    } else {
        assert_eq!(snapshot.tasks[&task].state, TaskState::AwaitingReview);
        assert!(run.text.contains(if official {
            "official-finished"
        } else {
            "remote-finished"
        }));
        assert!(
            snapshot
                .tools
                .iter()
                .any(|tool| tool.state.starts_with("remote_reported:"))
        );
        let outcome: serde_json::Value =
            serde_json::from_slice(&std::fs::read(root.path().join("permission-outcome")).unwrap())
                .unwrap();
        let expected = if mode == "allow" { "allow" } else { "deny" };
        assert_eq!(outcome["optionId"], expected);
        if cancel {
            assert!(!snapshot.interactions.is_empty());
        } else {
            assert!(run.tools.is_empty(), "未选择的bridge不能自动授予");
        }
    }
    assert!(snapshot.agents[&agent].current.is_none());
    assert!(
        snapshot
            .resources
            .values()
            .all(|resource| resource.released)
    );
    if official {
        let received: serde_json::Value =
            serde_json::from_slice(&std::fs::read(root.path().join("received")).unwrap()).unwrap();
        assert!(
            received["prompt"]
                .as_array()
                .unwrap()
                .iter()
                .any(|block| block["type"] == "image" && block["mimeType"] == "image/png")
        );
    }
    assert_reaped(root.path());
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
    assert_original_recovered(&journal_path);
}

fn assert_original_recovered(path: &std::path::Path) {
    let (_journal, recovered) = Journal::open(path).unwrap();
    assert!(recovered.sessions.values().any(|session| {
        session
            .messages
            .iter()
            .any(|message| message.content == "external real task")
    }));
}

fn assert_reaped(root: &std::path::Path) {
    #[cfg(unix)]
    {
        let pid: i32 = std::fs::read_to_string(root.join("remote-pid"))
            .unwrap()
            .parse()
            .unwrap();
        // SAFETY: 信号0仅观察合成子进程是否已核销。
        assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
    }
    #[cfg(not(unix))]
    let _ = root;
}
