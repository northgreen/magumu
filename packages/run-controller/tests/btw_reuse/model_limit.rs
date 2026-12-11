use super::*;

#[tokio::test]
async fn model_limit_applies_to_scheduling_and_btw_only_when_configured() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for limit in [None, Some(1)] {
                tokio::time::timeout(Duration::from_secs(15), scenario(limit))
                    .await
                    .unwrap();
            }
        })
        .await;
}

async fn scenario(limit: Option<usize>) {
    let root = tempfile::tempdir().unwrap();
    let model = Rc::new(Controlled::default());
    let mut config = AgentSettings::demo();
    assert_eq!(config.max_per_model, None);
    config.max_per_model = limit;
    let client = start(
        config,
        BTreeMap::from([("demo".into(), model.clone() as Rc<dyn Model>)]),
        Tools::default(),
        Journal::memory(),
        Snapshot::default(),
    )
    .unwrap()
    .client;
    let mut agents = Vec::new();
    let mut tasks = Vec::new();
    for index in 0..2 {
        let agent = client
            .command(Command::CreateAgent {
                name: format!("reader-{index}"),
                role: "reviewer".into(),
                model: "demo".into(),
                workspace: root.path().into(),
            })
            .await
            .unwrap();
        agents.push(agent);
        tasks.push(
            client
                .command(Command::SendMessage {
                    agent,
                    text: "hold this request".into(),
                    blocks: vec![],
                })
                .await
                .unwrap(),
        );
        if index == 0 || limit.is_none() {
            model.entered.notified().await;
        }
    }
    let branch = client
        .command(Command::StartBtw {
            agent: agents[0],
            text: "concurrent question".into(),
        })
        .await;
    if limit.is_some() {
        assert!(matches!(branch, Err(Error::InvalidTransition(_))));
        assert_eq!(model.requests.borrow().len(), 1);
        let mut events = client.subscribe();
        loop {
            let state = client.snapshot().await.unwrap();
            if state.scheduling.get(&tasks[1])
                == Some(&SchedulingWait::ModelCapacity)
            {
                break;
            }
            events.recv().await.unwrap();
        }
        model.release.add_permits(1);
        model.entered.notified().await;
        assert_eq!(model.requests.borrow().len(), 2);
        let state = client.snapshot().await.unwrap();
        assert!(!state.scheduling.contains_key(&tasks[1]));
    } else {
        let run = branch.unwrap();
        model.entered.notified().await;
        assert_eq!(model.requests.borrow().len(), 3);
        let state = client.snapshot().await.unwrap();
        assert!(state.scheduling.is_empty());
        assert!(!state.subagents[&run].drained);
        client.command(Command::CloseBtw { run }).await.unwrap();
    }
    model.release.add_permits(2);
    client.shutdown().await.unwrap();
}
