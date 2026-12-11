use super::*;
use std::io::{BufRead, BufReader};

#[tokio::test]
async fn recovery_requeues_only_unadmitted_mail_and_never_old_records() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let path = root.path().join("original.jsonl");
            let (journal, snapshot) = Journal::open(&path).unwrap();
            let model = ProbeModel::plain(false);
            let client = start_client(
                config(),
                BTreeMap::from([("test".into(), model as Rc<dyn Model>)]),
                journal,
                snapshot,
            );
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
            wait(&client, |snapshot| match mail(snapshot, id).delivery {
                MailDelivery::Queued { execution } => {
                    snapshot.scheduling.get(&execution)
                        == Some(&SchedulingWait::Disabled)
                }
                _ => false,
            })
            .await;
            let queued = client.durable_snapshot().await.unwrap();
            let MailDelivery::Queued { execution } = mail(&queued, id).delivery
            else {
                panic!("新邮件须绑定队列执行项")
            };
            assert_eq!(
                queued.scheduling.get(&execution),
                Some(&SchedulingWait::Disabled)
            );
            client
                .command(Command::SetAgentEnabled {
                    agent: to,
                    enabled: true,
                })
                .await
                .unwrap();
            let completed = wait(&client, |s| done(s, to)).await;
            let (run, _) = delivered(&completed, id).unwrap();
            client.shutdown().await.unwrap();
            let records = BufReader::new(std::fs::File::open(&path).unwrap())
                .lines()
                .map(|line| {
                    serde_json::from_str::<Snapshot>(&line.unwrap()).unwrap()
                })
                .collect::<Vec<_>>();
            let preparing = records
                .iter()
                .find(|snapshot| {
                    snapshot
                        .runs
                        .get(&run)
                        .is_some_and(|run| run.requests.is_empty())
                        && matches!(
                            mail(snapshot, id).delivery,
                            MailDelivery::Queued { .. }
                        )
                })
                .expect("须有真实Run创建后、请求准入前的检查点")
                .clone();
            let admitted = records
                .iter()
                .find(|snapshot| {
                    delivered(snapshot, id).is_some()
                        && snapshot.runs[&run].state == RunState::Generating
                })
                .expect("交付准入须先于模型结果单独落盘")
                .clone();
            for (index, mut crash) in
                [queued, preparing, admitted].into_iter().enumerate()
            {
                let expected_runs = crash.runs.len() + usize::from(index < 2);
                let delivered_before_restart = delivered(&crash, id).is_some();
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
                assert_eq!(
                    matches!(
                        mail(&recovered, id).delivery,
                        MailDelivery::Pending
                    ),
                    !delivered_before_restart
                );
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
                let snapshot = if delivered_before_restart {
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
                assert!(delivered(&snapshot, id).is_some());
                assert_eq!(
                    model.requests.borrow().len(),
                    usize::from(!delivered_before_restart)
                );
                assert_eq!(
                    mail(&snapshot, legacy).delivery,
                    MailDelivery::Historical
                );
                resumed.shutdown().await.unwrap();
                let (journal, recovered) = Journal::open(&restart).unwrap();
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
