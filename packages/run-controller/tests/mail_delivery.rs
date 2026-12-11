//! 真实 Actor/core/Journal 链上的收信唤醒、交付、回复及恢复回归。
use magumu_run_controller::*;
use std::{collections::BTreeMap, rc::Rc};
#[path = "mail_delivery/support.rs"]
mod support;
use support::*;
#[path = "mail_delivery/delegation.rs"]
mod delegation;
#[path = "mail_delivery/recovery.rs"]
mod recovery;

#[tokio::test]
async fn idle_mail_is_admitted_once_with_agent_identity() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let model = ProbeModel::plain(true);
            let client = start_client(
                config(),
                BTreeMap::from([(
                    "test".into(),
                    model.clone() as Rc<dyn Model>,
                )]),
                Journal::memory(),
                Snapshot::default(),
            );
            let from = add(&client, "sender", "test", root.path()).await;
            let to = add(&client, "receiver", "test", root.path()).await;
            let id = send(&client, from, to, "idle-mail-evidence").await;
            model.wait_entered().await;
            let snapshot = client.durable_snapshot().await.unwrap();
            let (run, index) = delivered(&snapshot, id).unwrap();
            assert_eq!(index, 0);
            assert_eq!(snapshot.runs[&run].agent, to);
            assert_eq!(snapshot.runs[&run].requests.len(), 1);
            assert!(snapshot.tasks.is_empty());
            let received = incoming(&model.requests.borrow()[0]);
            assert_eq!(received["from_agent"], from);
            assert_eq!(received["to_agent"], to);
            assert_eq!(received["id"], id);
            assert_eq!(received["text"], "idle-mail-evidence");
            let session = snapshot.agents[&to].session;
            assert!(snapshot.sessions[&session].messages.is_empty());
            model.release.notify_one();
            let finished = wait(&client, |s| done(s, to)).await;
            assert_eq!(finished.runs[&run].state, RunState::Completed);
            client
                .command(Command::UpdateRolePrompt {
                    role: "receiver".into(),
                    expected: finished.roles["receiver"].clone(),
                    prompt: "receiver revised".into(),
                })
                .await
                .unwrap();
            assert_eq!(client.snapshot().await.unwrap().runs.len(), 1);
            assert_eq!(model.requests.borrow().len(), 1);
            client.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn busy_mail_waits_for_next_request_without_cancelling_generation() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let model = ProbeModel::plain(true);
            let client = start_client(
                config(),
                BTreeMap::from([(
                    "test".into(),
                    model.clone() as Rc<dyn Model>,
                )]),
                Journal::memory(),
                Snapshot::default(),
            );
            let from = add(&client, "sender", "test", root.path()).await;
            let to = add(&client, "receiver", "test", root.path()).await;
            let turn = client
                .command(Command::SendMessage {
                    agent: to,
                    text: "original-user-input".into(),
                    blocks: vec![],
                })
                .await
                .unwrap();
            model.wait_entered().await;
            let first = send(&client, from, to, "busy-mail-one").await;
            let second = send(&client, from, to, "busy-mail-two").await;
            let held = client.snapshot().await.unwrap();
            assert_eq!(mail(&held, first).delivery, MailDelivery::Pending);
            assert_eq!(mail(&held, second).delivery, MailDelivery::Pending);
            assert_eq!(held.turns.len(), 1);
            assert!(held.agents[&to].queue.is_empty());
            assert!(!model.cancelled.get());
            model.release.notify_one();
            let snapshot = wait(&client, |s| done(s, to)).await;
            let (run, index) = delivered(&snapshot, first).unwrap();
            assert_eq!(index, 1);
            assert_eq!(delivered(&snapshot, second), Some((run, index)));
            assert_eq!(snapshot.turns[&turn].execution.attempts, [run]);
            assert_eq!(snapshot.runs[&run].requests.len(), 2);
            assert_eq!(model.requests.borrow().len(), 2);
            assert!(!model.cancelled.get());
            let record = &snapshot.runs[&run].requests[1];
            assert!(record.runtime_context.contains("busy-mail-one"));
            assert!(record.runtime_context.contains("busy-mail-two"));
            let session = snapshot.agents[&to].session;
            let user = snapshot.sessions[&session]
                .messages
                .iter()
                .filter(|message| message.role == "user")
                .collect::<Vec<_>>();
            assert_eq!(user.len(), 1);
            assert_eq!(user[0].content, "original-user-input");
            client.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn model_reply_keeps_reply_to_and_reports_saved_delivery() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let receiver = ProbeModel::new(false, |request, index| {
                if index == 0 {
                    let mail = incoming(request);
                    vec![call(
                        "agent.send",
                        serde_json::json!({
                            "to": mail["from_agent"], "reply_to": mail["id"],
                            "text": "linked-reply",
                        }),
                    )]
                } else {
                    vec![ModelEvent::Text("reply-finished".into())]
                }
            });
            let sender = ProbeModel::plain(false);
            let client = start_client(
                config(),
                BTreeMap::from([
                    ("sender".into(), sender.clone() as Rc<dyn Model>),
                    ("receiver".into(), receiver as Rc<dyn Model>),
                ]),
                Journal::memory(),
                Snapshot::default(),
            );
            let from = add(&client, "sender", "sender", root.path()).await;
            let to = add(&client, "receiver", "receiver", root.path()).await;
            let id = send(&client, from, to, "reply-request").await;
            let snapshot =
                wait(&client, |s| done(s, to) && done(s, from)).await;
            let reply = snapshot
                .mail
                .iter()
                .find(|mail| mail.reply_to == Some(id))
                .unwrap();
            assert_eq!((reply.from, reply.to), (to, from));
            assert_eq!(reply.text, "linked-reply");
            assert!(delivered(&snapshot, reply.id).is_some());
            let received = incoming(&sender.requests.borrow()[0]);
            assert_eq!(received["from_agent"], to);
            assert_eq!(received["to_agent"], from);
            assert_eq!(received["id"], reply.id);
            assert_eq!(received["reply_to"], id);
            assert_eq!(received["text"], "linked-reply");
            let output = snapshot
                .tools
                .iter()
                .find(|tool| tool.name == "agent.send")
                .unwrap();
            assert!(output.error.is_none(), "{:?}", output.error);
            let value = output.output.as_ref().unwrap();
            assert_eq!(value["saved"], true);
            assert_eq!(value["delivery"]["state"], "queued");
            assert!(matches!(
                client
                    .command(Command::Send {
                        from,
                        to,
                        task: None,
                        reply_to: Some(id),
                        text: "invalid".into(),
                    })
                    .await,
                Err(Error::InvalidArguments(_))
            ));
            client.shutdown().await.unwrap();
        })
        .await;
}
