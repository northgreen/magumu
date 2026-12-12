use super::*;

#[tokio::test]
async fn closing_identity_drains_while_reopened_identity_runs() {
    tokio::task::LocalSet::new()
        .run_until(async {
            tokio::time::timeout(Duration::from_secs(15), async {
                let root = tempfile::tempdir().unwrap();
                let model = Rc::new(Controlled::default());
                let hold = Rc::new(tokio::sync::Semaphore::new(0));
                *model.cancel_hold.borrow_mut() = Some(hold.clone());
                let path = root.path().join("journal.jsonl");
                let (journal, recovered) = Journal::open(&path).unwrap();
                let client = start(
                    AgentSettings::demo(),
                    BTreeMap::from([(
                        "demo".into(),
                        model.clone() as Rc<dyn Model>,
                    )]),
                    Tools::default(),
                    journal,
                    recovered,
                )
                .unwrap()
                .client;
                let agent = client
                    .command(Command::CreateAgent {
                        name: "source".into(),
                        role: "implementer".into(),
                        model: "demo".into(),
                        workspace: root.path().into(),
                    })
                    .await
                    .unwrap();
                let old = client
                    .command(Command::StartBtw {
                        agent,
                        text: "old identity secret".into(),
                    })
                    .await
                    .unwrap();
                model.entered.notified().await;
                let session = client.snapshot().await.unwrap().subagents[&old]
                    .agent
                    .session;
                client
                    .command(Command::StartBtw {
                        agent,
                        text: "queued old secret".into(),
                    })
                    .await
                    .unwrap();
                client
                    .command(Command::CloseBtw { run: old })
                    .await
                    .unwrap();
                model.cancelled.notified().await;
                let closing = client.snapshot().await.unwrap();
                assert!(closing.sessions.contains_key(&session));
                assert!(!closing.subagents[&old].drained);
                *model.cancel_hold.borrow_mut() = None;
                let fresh = client
                    .command(Command::StartBtw {
                        agent,
                        text: "fresh identity".into(),
                    })
                    .await
                    .unwrap();
                model.entered.notified().await;
                assert_ne!(fresh, old);
                let state = client.snapshot().await.unwrap();
                assert_ne!(state.subagents[&fresh].agent.session, session);
                // 旧关闭重复到达时只取消旧执行。
                client
                    .command(Command::CloseBtw { run: old })
                    .await
                    .unwrap();
                hold.add_permits(1);
                let mut events = client.subscribe();
                loop {
                    let state = client.snapshot().await.unwrap();
                    if !state.subagents.contains_key(&old) {
                        assert!(!state.sessions.contains_key(&session));
                        assert!(!state.runs.contains_key(&old));
                        assert!(state.subagents.contains_key(&fresh));
                        break;
                    }
                    events.recv().await.unwrap();
                }
                client
                    .command(Command::CloseBtw { run: old })
                    .await
                    .unwrap();
                model.release.add_permits(1);
                loop {
                    let state = client.snapshot().await.unwrap();
                    if state.subagents[&fresh].drained {
                        assert_eq!(
                            state.runs[&fresh].state,
                            RunState::Completed
                        );
                        assert_eq!(state.runs[&fresh].text, "branch answer");
                        assert!(!state.runs.contains_key(&old));
                        break;
                    }
                    events.recv().await.unwrap();
                }
                assert_eq!(model.requests.borrow().len(), 2);
                client
                    .command(Command::CloseBtw { run: fresh })
                    .await
                    .unwrap();
                let state = client.snapshot().await.unwrap();
                assert!(state.subagents.is_empty());
                assert!(state.sessions.values().all(|s| s.messages.is_empty()));
                client.shutdown().await.unwrap();
                let disk =
                    serde_json::to_value(Journal::read_latest(&path).unwrap())
                        .unwrap()
                        .to_string();
                assert!(!disk.contains("identity secret"));
                assert!(!disk.contains("queued old secret"));
                assert!(!disk.contains("branch answer"));
            })
            .await
            .unwrap();
        })
        .await;
}
