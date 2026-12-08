//! 人工注入旧请求帧，验证Actor登记及目标记录隔离。
use super::*;
use crate::request_control::Identity;

#[path = "request_restored_fixture.rs"]
mod restored_fixture;
use restored_fixture::RestoredFixture;

#[derive(Default)]
struct SettlementGates {
    first_entered: Notify,
    cancel_seen: Notify,
    second_entered: Notify,
    cancelled: Cell<bool>,
    release_first: CancellationToken,
    release_second: CancellationToken,
}

struct HeldSettlementModel {
    prefix: String,
    gates: Rc<SettlementGates>,
    requests: Rc<RefCell<Vec<ModelRequest>>>,
}

impl Model for HeldSettlementModel {
    fn generate(
        &self,
        request: ModelRequest,
        events: mpsc::Sender<ModelEvent>,
        cancel: CancellationToken,
    ) -> LocalFuture<Result<()>> {
        let index = self.requests.borrow().len();
        self.requests.borrow_mut().push(request);
        let gates = self.gates.clone();
        let text = format!(
            "{}{}",
            self.prefix,
            if index == 0 { "部分正文" } else { "完成" },
        );
        Box::pin(async move {
            if index > 1 {
                return Err(Error::Protocol("意外的第三次请求".into()));
            }
            emit(&events, ModelEvent::Text(text)).await?;
            if index == 0 {
                gates.first_entered.notify_one();
                tokio::select! {
                    _ = cancel.cancelled() => {
                        gates.cancelled.set(true);
                        gates.cancel_seen.notify_one();
                        gates.release_first.cancelled().await;
                    }
                    _ = gates.release_first.cancelled() => {}
                }
            } else {
                gates.second_entered.notify_one();
                gates.release_second.cancelled().await;
            }
            emit(&events, ModelEvent::Finished).await
        })
    }
}

async fn settlement_event(client: &Client, event: WorkerEvent) -> Result<()> {
    client
        .tx
        .send(Input::Worker(event))
        .await
        .map_err(|_| Error::Protocol("结算输入通道关闭".into()))
}

async fn settlement_control(
    client: &Client,
    run: Id,
    request: Identity,
    begin: bool,
) -> Result<Result<bool>> {
    let (reply, received) = oneshot::channel();
    let Identity { lease, index } = request;
    let operation = if begin {
        Operation::Begin {
            lease,
            index,
            cancel: CancellationToken::new(),
            reply,
        }
    } else {
        Operation::End {
            lease,
            index,
            reply,
        }
    };
    settlement_event(client, WorkerEvent::RequestControl { run, operation })
        .await?;
    received
        .await
        .map_err(|_| Error::Protocol("结算回执通道关闭".into()))
}

fn settlement_usage(input: u64, output: u64) -> ModelUsage {
    ModelUsage {
        input,
        output,
        cache_read: Some(input / 2),
        cache_write: Some(input / 4),
        reasoning: Some(output / 2),
    }
}

struct SettlementObservation {
    agent: Id,
    run: Id,
    turn: Id,
    message: Id,
    controls: Vec<Result<bool>>,
    in_flight: Snapshot,
    usage_snapshots: Vec<Snapshot>,
    routed: Snapshot,
    completed: Snapshot,
    cancelled: bool,
}

async fn inject_settlement_usage(
    client: &Client,
    run: Id,
    request: Identity,
    usage: ModelUsage,
) -> Result<Snapshot> {
    settlement_event(
        client,
        WorkerEvent::UsageDetails {
            run,
            request,
            usage,
        },
    )
    .await?;
    // 同一发送端的快照往返确认前一条事实已由 Actor 处理。
    client.snapshot().await
}

async fn observe_settlement(
    client: &Client,
    agent: Id,
    prefix: &str,
    gates: &SettlementGates,
    usage: &ModelUsage,
) -> Result<SettlementObservation> {
    let mut events = client.subscribe();
    let turn = client.command(send_message(agent, prefix, "主线")).await?;
    gates.first_entered.notified().await;
    let started = wait_snapshot(client, &mut events, |snapshot| {
        snapshot.runs.values().any(|run| {
            run.agent == agent && run.text == format!("{prefix}部分正文")
        })
    })
    .await?;
    let record = started
        .runs
        .values()
        .find(|run| run.agent == agent && run.task == turn)
        .ok_or_else(|| Error::Protocol("结算测试缺少首 Run".into()))?;
    let run = record.id;
    let old = Identity {
        lease: record.lease,
        index: 0,
    };
    let current = Identity { index: 1, ..old };
    let mut controls = vec![
        settlement_control(client, run, current, false).await?,
        settlement_control(client, run, old, true).await?,
    ];
    let message = client
        .command(send_message(agent, prefix, "后续输入"))
        .await?;
    gates.cancel_seen.notified().await;
    let cancelled = gates.cancelled.get();
    gates.release_first.cancel();
    gates.second_entered.notified().await;
    let in_flight = client.snapshot().await?;

    // 人工帧检验 Actor 目标记录与取消登记；未模拟网络迟到。
    let mut usage_snapshots = Vec::new();
    for _ in 0..2 {
        usage_snapshots.push(
            inject_settlement_usage(client, run, old, usage.clone()).await?,
        );
    }
    for (identity, bogus) in [
        (
            Identity {
                lease: old.lease.wrapping_add(1),
                ..old
            },
            settlement_usage(usage.input * 2, usage.output * 2),
        ),
        (
            Identity {
                index: in_flight.runs[&run].requests.len(),
                ..old
            },
            settlement_usage(usage.input * 3, usage.output * 3),
        ),
    ] {
        usage_snapshots
            .push(inject_settlement_usage(client, run, identity, bogus).await?);
    }
    settlement_event(
        client,
        WorkerEvent::Finish {
            run,
            request: old,
            finish: ModelFinish {
                reason: StopReason::Stop,
                raw_reason: Some(prefix.into()),
            },
        },
    )
    .await?;
    settlement_event(
        client,
        WorkerEvent::RequestFailed {
            run,
            request: old,
            error: Error::RequestInterrupted,
        },
    )
    .await?;
    let routed = client.snapshot().await?;
    // 非空恢复保护在真实最新请求成功前须保留。
    controls.push(settlement_control(client, run, old, false).await?);
    controls.push(settlement_control(client, run, old, true).await?);
    controls.push(settlement_control(client, run, current, true).await?);
    gates.release_second.cancel();
    let completed = wait_snapshot(client, &mut events, |snapshot| {
        snapshot.agents.get(&agent).is_some_and(|agent| {
            agent.current.is_none() && agent.queue.is_empty()
        })
    })
    .await?;
    Ok(SettlementObservation {
        agent,
        run,
        turn,
        message,
        controls,
        in_flight,
        usage_snapshots,
        routed,
        completed,
        cancelled,
    })
}

fn assert_settlement_usage(snapshot: &Snapshot, run: Id, usage: &ModelUsage) {
    let record = &snapshot.runs[&run];
    assert_eq!(record.requests.len(), 2);
    assert_eq!(record.requests[0].usage.as_ref(), Some(usage));
    assert_eq!(record.requests[1].usage, None);
    assert_eq!(record.input_tokens, usage.input);
    assert_eq!(record.output_tokens, usage.output);
}

fn assert_settlement(
    seen: &SettlementObservation,
    prefix: &str,
    usage: &ModelUsage,
    fixture: &RestoredFixture,
) {
    fixture.assert_snapshot(&seen.in_flight, true);
    fixture.assert_snapshot(&seen.routed, true);
    fixture.assert_snapshot(&seen.completed, false);
    assert!(seen.cancelled, "坏回执后原请求仍须收到真实插话取消");
    for (index, result) in seen.controls.iter().enumerate() {
        if matches!(index, 0 | 2) {
            assert!(matches!(result, Err(Error::Protocol(_))));
        } else {
            assert!(matches!(result, Err(Error::Cancelled)));
        }
    }
    let active = &seen.in_flight.runs[&seen.run];
    assert_eq!(active.requests.len(), 2);
    assert_ne!(active.state, RunState::Completed);
    assert_eq!(active.requests[1].usage, None);
    assert_eq!(active.requests[1].finish, None);
    assert!(active.requests[1].failure.is_none());
    assert_eq!(seen.in_flight.agents[&seen.agent].current, Some(seen.turn));
    for snapshot in &seen.usage_snapshots {
        assert_settlement_usage(snapshot, seen.run, usage);
    }
    assert_settlement_usage(&seen.routed, seen.run, usage);
    let routed = &seen.routed.runs[&seen.run].requests;
    assert_eq!(
        routed[0].finish,
        Some(ModelFinish {
            reason: StopReason::Stop,
            raw_reason: Some(prefix.into()),
        }),
    );
    assert!(matches!(routed[0].failure, Some(Error::RequestInterrupted)));
    assert_eq!(routed[1].finish, None);
    assert!(routed[1].failure.is_none());
    assert_settlement_usage(&seen.completed, seen.run, usage);
    assert_completed_with_history(
        &Observation {
            held: seen.in_flight.clone(),
            completed: seen.completed.clone(),
            agent: seen.agent,
            run: seen.run,
            turn: seen.turn,
            message: seen.message,
            pending: true,
            cancelled_while_held: seen.cancelled,
        },
        prefix,
        ActorOrder::MessageFirst,
        std::slice::from_ref(&fixture.history),
    );
}

pub(super) async fn property_scenario(prefix: String, input: u64, output: u64) {
    let root = tempfile::tempdir().expect("创建隔离结算工作区");
    let gates = Rc::new(SettlementGates::default());
    let requests = Rc::new(RefCell::new(Vec::new()));
    let model: Rc<dyn Model> = Rc::new(HeldSettlementModel {
        prefix: prefix.clone(),
        gates: gates.clone(),
        requests: requests.clone(),
    });
    let app = Application::new();
    let usage = settlement_usage(input, output);
    let mut client = None;
    let mut fixture = None;
    let seeded = restored_fixture::seed(root.path(), &prefix).await;
    let observed = tokio::time::timeout(Duration::from_secs(10), async {
        fixture = Some(seeded?);
        let seed = fixture.as_ref().unwrap();
        app.start()
            .await
            .map_err(|error| Error::Protocol(error.to_string()))?;
        let mut config = AgentSettings::demo();
        config.context_limit = 1_000_000;
        // 用量清算只观察本夹具事件，磁盘提醒在资源回归独立验证。
        config.resources.filesystem_floor_bytes =
            std::num::NonZeroU64::new(1).unwrap();
        let started = start_in_application(
            app.clone(),
            config,
            BTreeMap::from([("test".into(), model)]),
            Tools::in_application(app.clone()),
            Journal::memory(),
            seed.snapshot.clone(),
        )?
        .runtime;
        client = Some(started.clone());
        observe_settlement(&started, seed.agent, &prefix, &gates, &usage).await
    })
    .await;

    gates.release_first.cancel();
    gates.release_second.cancel();
    if !matches!(&observed, Ok(Ok(_))) {
        app.cancellation().cancel();
    }
    let closed = match &client {
        Some(client) => Some(
            tokio::time::timeout(Duration::from_secs(3), client.shutdown())
                .await,
        ),
        None => None,
    };
    if matches!(&closed, Some(Err(_)) | Some(Ok(Err(_)))) {
        app.cancellation().cancel();
    }
    let app_closed =
        tokio::time::timeout(Duration::from_secs(3), app.shutdown()).await;
    drop(client);
    app_closed.expect("应用须及时排空").expect("应用关闭成功");
    if let Some(closed) = closed {
        closed.expect("协调器须及时排空").expect("协调器关闭成功");
    }
    assert_eq!(app.executor().live_endpoints(), 0);
    let seen = observed
        .expect("结算观察须在十秒内完成")
        .expect("结算观察成功");
    let fixture = fixture.expect("真实恢复来源已生成");
    assert_settlement(&seen, &prefix, &usage, &fixture);
    assert_eq!(requests.borrow().len(), 2, "恰好两次真实模型请求");
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(4))]
    #[test]
    fn actor_routes_old_settlement_without_replacing_active_request(
        prefix in "[a-z一-龥]{1,20}",
        input in 1u64..100_000,
        output in 1u64..100_000,
    ) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("创建本地结算运行时");
        runtime.block_on(tokio::task::LocalSet::new().run_until(
            property_scenario(prefix, input, output),
        ));
    }
}
