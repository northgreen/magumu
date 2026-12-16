use super::*;
use composition_compat::{Effect, ExportObject, Object};
use std::{path::Path, time::Duration};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

#[derive(Clone, Default)]
struct ProjectionGate {
    entered: Rc<Notify>,
    release: CancellationToken,
}

impl ProjectionGate {
    async fn install(&self, app: &Application) {
        let host = app.clone();
        let gate = self.clone();
        app.provide(components::context::contract(), move |owner, executor| {
            let (host, gate) = (host.clone(), gate.clone());
            Box::pin(async move {
                let native =
                    Rc::new(components::context::ContextService::new(host))
                        .export(&executor, owner.clone())?;
                Object::export(
                    &executor,
                    owner,
                    components::context::contract(),
                    move |context, method, args| {
                        let (native, gate) = (native.clone(), gate.clone());
                        Box::pin(async move {
                            if matches!(
                                method.as_str(),
                                "project" | "project_window"
                            ) {
                                gate.entered.notify_one();
                                gate.release.cancelled().await;
                            }
                            let result =
                                native.invoke(&context, &method, args).await?;
                            Ok(Effect::read(result))
                        })
                    },
                )
            })
        })
        .await
        .unwrap();
    }
}

async fn read_checkpoint(client: &Client, path: &Path) -> Snapshot {
    client.durable_snapshot().await.expect("须确认检查点");
    Journal::read_latest(path).expect("须从 SQLite 读取检查点")
}

#[tokio::test]
async fn recovery_requeues_only_unadmitted_mail_and_never_old_records() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let path = root.path().join("original.jsonl");
            let (journal, snapshot) = Journal::open(&path).unwrap();
            let app = Application::new();
            app.start().await.unwrap();
            let projection = ProjectionGate::default();
            projection.install(&app).await;
            let model = ProbeModel::plain(true);
            let client = start_in_application(
                app.clone(),
                config(),
                BTreeMap::from([(
                    "test".into(),
                    model.clone() as Rc<dyn Model>,
                )]),
                Tools::in_application(app.clone()),
                journal,
                snapshot,
            )
            .unwrap()
            .client;
            let from = add(&client, "sender", "test", root.path()).await;
            let to = add(&client, "receiver", "test", root.path()).await;
            client
                .command(Command::SetAgentEnabled {
                    agent: to,
                    enabled: false,
                })
                .await
                .unwrap();
            let id = send(&client, from, to, "recover-new-mail").await;
            let waiting =
                wait(&client, |snapshot| match mail(snapshot, id).delivery {
                    MailDelivery::Queued { execution } => {
                        snapshot.scheduling.get(&execution)
                            == Some(&SchedulingWait::Disabled)
                    }
                    _ => false,
                })
                .await;
            let MailDelivery::Queued { execution } =
                mail(&waiting, id).delivery
            else {
                panic!("新邮件须绑定队列执行项")
            };
            let queued = read_checkpoint(&client, &path).await;
            assert_eq!(
                mail(&queued, id).delivery,
                MailDelivery::Queued { execution }
            );
            assert!(queued.runs.is_empty());

            client
                .command(Command::SetAgentEnabled {
                    agent: to,
                    enabled: true,
                })
                .await
                .unwrap();
            tokio::time::timeout(
                Duration::from_secs(10),
                projection.entered.notified(),
            )
            .await
            .expect("须进入请求准入前的上下文投影");
            let preparing = read_checkpoint(&client, &path).await;
            assert_eq!(
                mail(&preparing, id).delivery,
                MailDelivery::Queued { execution }
            );
            assert_eq!(preparing.runs.len(), 1);
            let run = preparing.runs.values().next().unwrap();
            assert_eq!((run.agent, run.task), (to, execution));
            assert!(run.requests.is_empty(), "准备阶段尚未准入请求");
            let run = run.id;
            projection.release.cancel();

            model.wait_entered().await;
            let admitted = Journal::read_latest(&path)
                .expect("调用模型前须已落盘交付准入");
            assert_eq!(delivered(&admitted, id), Some((run, 0)));
            assert_eq!(admitted.runs[&run].state, RunState::Generating);
            assert_eq!(admitted.runs[&run].requests.len(), 1);
            assert!(admitted.runs[&run].requests[0].finish.is_none());
            assert!(admitted.runs[&run].text.is_empty());
            model.release.notify_one();
            let completed = wait(&client, |s| done(s, to)).await;
            assert_eq!(delivered(&completed, id), Some((run, 0)));
            assert_eq!(completed.runs[&run].state, RunState::Completed);
            client.shutdown().await.unwrap();
            app.shutdown().await.unwrap();
            for (index, mut crash) in
                [queued, preparing, admitted].into_iter().enumerate()
            {
                let prior_delivery = delivered(&crash, id);
                let expected_runs =
                    crash.runs.len() + usize::from(prior_delivery.is_none());
                let legacy = crash.next_id + 1;
                crash.next_id = legacy;
                crash.mail.push(
                    serde_json::from_value(serde_json::json!({
                        "id": legacy, "from": from, "to": to, "task": null,
                        "reply_to": null, "text": "legacy-mail-stays-history"
                    }))
                    .unwrap(),
                );
                let restart =
                    root.path().join(format!("restart-{index}.jsonl"));
                let (mut journal, _) = Journal::open(&restart).unwrap();
                journal.append(&crash).unwrap();
                drop(journal);
                let (journal, recovered) = Journal::open(&restart).unwrap();
                assert_eq!(
                    mail(&recovered, legacy).delivery,
                    MailDelivery::Historical
                );
                if let Some(delivery) = prior_delivery {
                    assert_eq!(delivered(&recovered, id), Some(delivery));
                } else {
                    assert_eq!(
                        mail(&recovered, id).delivery,
                        MailDelivery::Pending
                    );
                }
                let model = ProbeModel::plain(false);
                let resumed = start_client(
                    config(),
                    BTreeMap::from([(
                        "test".into(),
                        model.clone() as Rc<dyn Model>,
                    )]),
                    journal,
                    recovered,
                );
                resumed
                    .command(Command::SetAgentEnabled {
                        agent: to,
                        enabled: true,
                    })
                    .await
                    .unwrap();
                let snapshot = if prior_delivery.is_some() {
                    resumed.durable_snapshot().await.unwrap()
                } else {
                    wait(&resumed, |s| {
                        done(s, to)
                            && s.runs.len() == expected_runs
                            && delivered(s, id).is_some()
                    })
                    .await
                };
                assert_eq!(snapshot.runs.len(), expected_runs);
                let resumed_delivery = delivered(&snapshot, id).unwrap();
                if let Some(delivery) = prior_delivery {
                    assert_eq!(resumed_delivery, delivery);
                }
                assert_eq!(
                    model.requests.borrow().len(),
                    usize::from(prior_delivery.is_none())
                );
                assert_eq!(
                    mail(&snapshot, legacy).delivery,
                    MailDelivery::Historical
                );
                resumed.shutdown().await.unwrap();
                let (journal, recovered) = Journal::open(&restart).unwrap();
                assert_eq!(delivered(&recovered, id), Some(resumed_delivery));
                let probe = ProbeModel::plain(false);
                let again = start_client(
                    config(),
                    BTreeMap::from([(
                        "test".into(),
                        probe.clone() as Rc<dyn Model>,
                    )]),
                    journal,
                    recovered,
                );
                again
                    .command(Command::SetAgentEnabled {
                        agent: to,
                        enabled: true,
                    })
                    .await
                    .unwrap();
                assert_eq!(
                    again.snapshot().await.unwrap().runs.len(),
                    expected_runs
                );
                assert!(probe.requests.borrow().is_empty());
                again.shutdown().await.unwrap();
            }
        })
        .await;
}
