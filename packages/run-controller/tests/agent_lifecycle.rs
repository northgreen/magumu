//! 真实 Actor/core/Journal 路径上的关闭准入、实际排空与历史身份。
use magumu_run_controller::*;
use std::{collections::BTreeMap, rc::Rc};
#[path = "agent_lifecycle/support.rs"]
mod support;
use support::*;
#[path = "agent_lifecycle/drain.rs"]
mod drain;

#[tokio::test]
async fn stop_and_restart_wait_for_model_cleanup_and_reject_closing_mutations()
{
    tokio::task::LocalSet::new()
        .run_until(async {
            for restart in [false, true] {
                let root = tempfile::tempdir().unwrap();
                let model = DrainingModel::new();
                let client = start_client(
                    config(),
                    BTreeMap::from([(
                        "test".into(),
                        model.clone() as Rc<dyn Model>,
                    )]),
                    Journal::memory(),
                    Snapshot::default(),
                );
                let agent = add(&client, "sender", "test", root.path()).await;
                let turn = message(&client, agent, "preserve-history").await;
                notified(&model.entered).await;
                let before = client.durable_snapshot().await.unwrap();
                let session = before.agents[&agent].session;
                let pending =
                    message(&client, agent, "cancel-pending-input").await;
                let operation = if restart {
                    Command::RestartAgent { agent }
                } else {
                    Command::SetAgentEnabled {
                        agent,
                        enabled: false,
                    }
                };
                let request = client.clone();
                let same = operation.clone();
                let closing = tokio::task::spawn_local(async move {
                    request.command(operation).await
                });
                notified(&model.cancelling).await;
                let held = client.durable_snapshot().await.unwrap();
                assert!(!closing.is_finished());
                assert!(!model.cleaned.get());
                assert!(!held.agents[&agent].enabled);
                assert!(held.agent_lifecycle.contains_key(&agent));
                assert!(
                    held.interjections
                        .iter()
                        .any(|item| { item.id == pending && item.withdrawn })
                );
                for command in [
                    Command::SetAgentEnabled {
                        agent,
                        enabled: true,
                    },
                    Command::ClearSession { agent },
                    Command::SendMessage {
                        agent,
                        text: "late".into(),
                        blocks: vec![],
                    },
                    Command::DestroyAgent { agent },
                    Command::ChangeModel {
                        agent,
                        model: "test".into(),
                    },
                ] {
                    assert!(matches!(
                        client.command(command).await,
                        Err(Error::InvalidTransition(_))
                    ));
                }
                let request = client.clone();
                let attached = tokio::task::spawn_local(async move {
                    request.command(same).await
                });
                model.release.notify_one();
                assert_eq!(closing.await.unwrap().unwrap(), agent);
                assert_eq!(attached.await.unwrap().unwrap(), agent);
                assert!(model.cleaned.get());
                let finished = client.durable_snapshot().await.unwrap();
                assert!(finished.agent_lifecycle.is_empty());
                assert_eq!(finished.agents[&agent].session, session);
                assert_eq!(finished.agents[&agent].enabled, restart);
                assert_eq!(
                    finished.turns[&turn].execution.state,
                    TaskState::Cancelled
                );
                assert!(
                    finished.sessions[&session]
                        .messages
                        .iter()
                        .any(|message| message.content == "preserve-history")
                );
                assert!(finished.runs.values().all(|run| {
                    finished.resources.get(&run.id).is_none_or(|r| r.released)
                }));
                if restart {
                    let next = message(&client, agent, "next-input").await;
                    wait(&client, |s| {
                        s.turns[&next].execution.state.terminal()
                    })
                    .await;
                    assert_eq!(client.snapshot().await.unwrap().runs.len(), 2);
                }
                client.shutdown().await.unwrap();
            }
        })
        .await;
}

#[tokio::test]
async fn idle_stop_returns_unstarted_tasks_and_cancels_queued_turns() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let client = start_client(
                config(),
                BTreeMap::new(),
                Journal::memory(),
                Snapshot::default(),
            );
            let agent = add(&client, "sender", "", root.path()).await;
            stop(&client, agent).await;
            let turn = message(&client, agent, "queued-turn").await;
            let task = client
                .command(Command::CreateTask {
                    title: "unstarted-task".into(),
                    acceptance: "retain".into(),
                    parent: None,
                    dependencies: vec![],
                })
                .await
                .unwrap();
            client
                .command(Command::AssignTask {
                    task,
                    agent,
                    revision: 0,
                })
                .await
                .unwrap();
            let before = client.durable_snapshot().await.unwrap();
            let authority = before.tasks[&task].authority.clone();
            stop(&client, agent).await;
            let snapshot = client.durable_snapshot().await.unwrap();
            assert_eq!(snapshot.tasks[&task].state, TaskState::Unassigned);
            assert_eq!(snapshot.tasks[&task].assigned, None);
            assert_eq!(snapshot.tasks[&task].authority, authority);
            assert!(!snapshot.task_metadata[&task].started);
            assert_eq!(
                snapshot.turns[&turn].execution.state,
                TaskState::Cancelled
            );
            assert!(snapshot.agents[&agent].queue.is_empty());
            client
                .command(Command::RestartAgent { agent })
                .await
                .unwrap();
            assert!(client.snapshot().await.unwrap().runs.is_empty());
            client.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn destroy_preserves_identity_mail_history_and_workspace_on_reopen() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let path = root.path().join("journal.jsonl");
            let workspace_file = root.path().join("keep.txt");
            std::fs::write(&workspace_file, "keep workspace").unwrap();
            let (journal, snapshot) = Journal::open(&path).unwrap();
            let client =
                start_client(config(), BTreeMap::new(), journal, snapshot);
            let agent = add(&client, "sender", "", root.path()).await;
            let sender = add(&client, "receiver", "", root.path()).await;
            stop(&client, agent).await;
            let queued = client
                .command(Command::Send {
                    from: sender,
                    to: agent,
                    task: None,
                    reply_to: None,
                    text: "mail-before-destroy".into(),
                })
                .await
                .unwrap();
            let session =
                client.snapshot().await.unwrap().agents[&agent].session;
            assert_eq!(
                client
                    .command(Command::DestroyAgent { agent })
                    .await
                    .unwrap(),
                agent
            );
            assert_eq!(
                client
                    .command(Command::DestroyAgent { agent })
                    .await
                    .unwrap(),
                agent
            );
            let snapshot = client.durable_snapshot().await.unwrap();
            assert!(!snapshot.agents.contains_key(&agent));
            assert!(snapshot.retired_agents.contains_key(&agent));
            assert!(snapshot.sessions.contains_key(&session));
            assert_eq!(snapshot.subject(agent).unwrap().id, agent);
            assert_eq!(
                snapshot
                    .mail
                    .iter()
                    .find(|mail| mail.id == queued)
                    .unwrap()
                    .delivery,
                MailDelivery::RecipientDestroyed
            );
            assert!(matches!(
                client.command(Command::ClearSession { agent }).await,
                Err(Error::InvalidTransition(_))
            ));
            assert!(matches!(
                client
                    .command(Command::DestroyAgent {
                        agent: snapshot.next_id + 100,
                    })
                    .await,
                Err(Error::Unknown(_))
            ));
            client
                .command(Command::DestroyAgent { agent: sender })
                .await
                .unwrap();
            client.shutdown().await.unwrap();
            let (journal, recovered) = Journal::open(&path).unwrap();
            assert!(recovered.agents.is_empty());
            assert_eq!(recovered.retired_agents.len(), 2);
            assert!(recovered.sessions.contains_key(&session));
            let high = recovered.next_id;
            let client =
                start_client(config(), BTreeMap::new(), journal, recovered);
            assert!(client.durable_snapshot().await.unwrap().agents.is_empty());
            assert_eq!(
                client
                    .command(Command::DestroyAgent { agent })
                    .await
                    .unwrap(),
                agent
            );
            let new_agent = add(&client, "sender", "", root.path()).await;
            assert!(new_agent > high);
            assert_eq!(
                std::fs::read_to_string(workspace_file).unwrap(),
                "keep workspace"
            );
            client.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn recovered_pending_destroy_finishes_before_new_admission() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let client = start_client(
                config(),
                BTreeMap::new(),
                Journal::memory(),
                Snapshot::default(),
            );
            let agent = add(&client, "sender", "", root.path()).await;
            let mut snapshot = client.durable_snapshot().await.unwrap();
            client.shutdown().await.unwrap();
            snapshot.agent_lifecycle.insert(
                agent,
                AgentLifecycle {
                    operation: AgentLifecycleOperation::Destroy,
                    stage: AgentLifecycleStage::Execution,
                    error: Some(Error::Io(
                        "previous-runtime-cleanup-failed".into(),
                    )),
                },
            );
            let path = root.path().join("pending.jsonl");
            let (mut journal, _) = Journal::open(&path).unwrap();
            journal.append(&snapshot).unwrap();
            drop(journal);
            let (journal, snapshot) = Journal::open(&path).unwrap();
            assert_eq!(
                snapshot.agent_lifecycle[&agent].error,
                Some(Error::Io("previous-runtime-cleanup-failed".into()))
            );
            let client =
                start_client(config(), BTreeMap::new(), journal, snapshot);
            let recovered =
                wait(&client, |s| s.retired_agents.contains_key(&agent)).await;
            assert!(recovered.agents.is_empty());
            assert!(recovered.agent_lifecycle.is_empty());
            assert!(recovered.runs.is_empty());
            client.shutdown().await.unwrap();
        })
        .await;
}
