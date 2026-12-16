//! 请求准备与工具组确认切点的私有性质测试。
use super::*;
use crate::coordinator::ActorClient as Client;
use proptest::prelude::*;
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    future::Future,
    path::Path,
    rc::Rc,
    time::Duration,
};
use tokio::sync::{Notify, oneshot};
use tokio_util::sync::CancellationToken;

mod assertions;
mod model;
mod policy;
use assertions::*;
use model::Probe;
use policy::{Cut, Gate};

struct Seen {
    agent: Id,
    run: Id,
    turn: Id,
    input: Id,
    held: Snapshot,
    final_snapshot: Snapshot,
    disk: Option<Snapshot>,
    recovered: Option<Snapshot>,
    writes: usize,
    generation: u64,
}

fn config() -> AgentSettings {
    let mut config = AgentSettings::demo();
    config.context_limit = 1_000_000;
    // 夹具只验证检查点故障，保留资源服务但隔离宿主磁盘提醒。
    config.resources.filesystem_floor_bytes =
        std::num::NonZeroU64::new(1).unwrap();
    config
}

async fn bounded<T>(future: impl Future<Output = Result<T>>) -> Result<T> {
    tokio::time::timeout(Duration::from_secs(10), future)
        .await
        .map_err(|_| Error::Protocol("私有切点观察超时".into()))?
}

async fn wait_snapshot(
    client: &Client,
    ready: impl Fn(&Snapshot) -> bool,
) -> Result<Snapshot> {
    let mut events = client.subscribe();
    loop {
        let snapshot = client.snapshot().await?;
        if ready(&snapshot) {
            return Ok(snapshot);
        }
        events
            .recv()
            .await
            .map_err(|e| Error::Protocol(e.to_string()))?;
    }
}

fn message(agent: Id, prefix: &str, suffix: &str) -> Command {
    Command::SendMessage {
        agent,
        text: format!("{prefix}{suffix}"),
        blocks: vec![],
    }
}

async fn enqueue(
    client: &Client,
    command: Command,
) -> Result<oneshot::Receiver<Result<Id>>> {
    let (reply, response) = oneshot::channel();
    client
        .tx
        .send(crate::coordinator::Input::Command(command, reply))
        .await
        .map_err(|_| Error::Protocol("命令通道已关闭".into()))?;
    Ok(response)
}

async fn receipt(response: oneshot::Receiver<Result<Id>>) -> Result<Id> {
    response
        .await
        .map_err(|_| Error::Protocol("命令确认已关闭".into()))?
}

async fn accepted(
    client: &Client,
    agent: Id,
    prefix: &str,
) -> Result<(Snapshot, Id)> {
    let text = format!("{prefix}插话");
    let snapshot = wait_snapshot(client, |snapshot| {
        snapshot
            .interjections
            .iter()
            .any(|m| m.agent == agent && m.text == text && !m.delivered)
    })
    .await?;
    let input = snapshot
        .interjections
        .iter()
        .find(|m| m.text == text)
        .ok_or_else(|| Error::Protocol("插话未被接收".into()))?;
    let id = input.id;
    check(!input.withdrawn, "插话意外撤回")?;
    Ok((snapshot, id))
}

async fn observe(
    client: &Client,
    root: &Path,
    prefix: &str,
    gate: &Gate,
    probe: &Probe,
) -> Result<Seen> {
    let (mut seen, first, reply) = bounded(async {
        let agent = client
            .command(Command::CreateAgent {
                name: prefix.into(),
                role: "implementer".into(),
                model: "test".into(),
                workspace: root.into(),
            })
            .await?;
        let first = enqueue(client, message(agent, prefix, "主线")).await?;
        match gate.cut {
            Cut::Prepared => gate.entered.notified().await,
            Cut::ToolReceipts => {
                probe.entered.notified().await;
                wait_snapshot(client, |s| {
                    s.runs.values().any(|r| {
                        r.agent == agent
                            && r.text == format!("{prefix}部分正文")
                    })
                })
                .await?;
            }
        }
        let before = client.snapshot().await?;
        let run = run_for(&before, agent)?;
        let (run_id, turn) = (run.id, run.task);
        if matches!(gate.cut, Cut::Prepared) {
            check(run.requests.len() == 1, "准备切点须恰有首请求")?;
            check(
                run.requests[0].finish.is_none()
                    && run.requests[0].failure.is_none(),
                "首请求准备尚待确认",
            )?;
            check(probe.requests.borrow().is_empty(), "准备确认前模型已开始")?;
        }
        // 只把命令送入 Actor；确认须留到屏障释放之后。
        let mut reply = enqueue(client, message(agent, prefix, "插话")).await?;
        let (accepted, input) = accepted(client, agent, prefix).await?;
        if matches!(gate.cut, Cut::Prepared) {
            check(
                matches!(
                    reply.try_recv(),
                    Err(oneshot::error::TryRecvError::Empty)
                ),
                "准备门持有时插话意外获得持久确认",
            )?;
        }
        if matches!(gate.cut, Cut::ToolReceipts) {
            gate.entered.notified().await;
            check(probe.cancelled.get(), "模型须先观察真实取消")?;
        }
        let held = client.snapshot().await?;
        check(
            held.interjections.iter().any(|m| {
                m.id == input && m.run == Some(run_id) && !m.delivered
            }),
            "门持有时插话须保持未交付",
        )?;
        check(accepted.runs.contains_key(&run_id), "插话须归原 Run")?;
        let writes = gate.writes.get();
        let seen = Seen {
            agent,
            run: run_id,
            turn,
            input,
            held: held.clone(),
            final_snapshot: held,
            disk: None,
            recovered: None,
            writes,
            generation: Journal::durable_generation(&root.join("source"))?,
        };
        Ok((seen, first, reply))
    })
    .await?;
    match gate.cut {
        Cut::Prepared => {
            bounded(async {
                check(
                    probe.requests.borrow().is_empty(),
                    "门持有时模型已开始",
                )?;
                gate.release.cancel();
                let first_turn = receipt(first).await?;
                check(first_turn == seen.turn, "首消息须沿用会话轮次")?;
                check(
                    receipt(reply).await? == seen.input,
                    "原插话 ID 确认改变",
                )?;
                seen.final_snapshot = wait_snapshot(client, |s| {
                    s.agents.get(&seen.agent).is_some_and(|a| {
                        a.current.is_none() && a.queue.is_empty()
                    })
                })
                .await?;
                Ok(())
            })
            .await?;
        }
        Cut::ToolReceipts => {
            check(
                probe.requests.borrow().len() == 1,
                "工具组确认前发生续请求",
            )?;
            let crash = root.join("crash");
            // 数据库及 WAL 原样复制，保留此切点的提交事实。
            crash_image(&root.join("source"), &crash)?;
            let (disk, recovered) = recover(&crash).await?;
            seen.disk = Some(disk);
            seen.recovered = Some(recovered);
            check(
                probe.requests.borrow().len() == 1,
                "恢复观察期间原模型发生续请求",
            )?;
            check(gate.writes.get() == seen.writes, "持有门时存储调用增加")?;
            check(
                Journal::durable_generation(&root.join("source"))?
                    == seen.generation,
                "持有门时持久代次增加",
            )?;
            gate.release.cancel();
            // 这里只读最终回执；绝无 Stop 或提前取消。
            bounded(async {
                loop {
                    if let Some(result) = client.shutdown_result() {
                        check(
                            result == Err(expected(prefix)),
                            "Actor 最终回执须保留精确策略业务 Io",
                        )?;
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
                check(
                    probe.requests.borrow().len() == 1,
                    "策略确认失败后发生续请求",
                )?;
                check(
                    gate.writes.get() == seen.writes,
                    "策略确认失败后稳定存储继续写入",
                )?;
                check(
                    Journal::durable_generation(&root.join("source"))?
                        == seen.generation,
                    "策略确认失败后持久代次增加",
                )?;
                Ok(())
            })
            .await?;
            drop((first, reply));
        }
    }
    Ok(seen)
}

fn expected(prefix: &str) -> Error {
    Error::Io(format!("{prefix}策略业务确认失败"))
}

async fn recover(path: &Path) -> Result<(Snapshot, Snapshot)> {
    let disk = Journal::read_latest(path)?;
    let (journal, restored) = Journal::open(path)?;
    let app = Application::new();
    let calls = Rc::new(Cell::new(0));
    let mut client = None;
    let observed = bounded(async {
        app.start()
            .await
            .map_err(|e| Error::Protocol(e.to_string()))?;
        client = Some(
            start_in_application(
                app.clone(),
                config(),
                BTreeMap::from([(
                    "test".into(),
                    Rc::new(model::RecoveryModel(calls.clone()))
                        as Rc<dyn Model>,
                )]),
                Tools::in_application(app.clone()),
                journal,
                restored,
            )?
            .runtime,
        );
        let client = client.as_ref().ok_or(Error::Interrupted)?;
        // 两次真实快照往返夹住 200ms 调度观察，保持原门持有。
        let first = client.snapshot().await?;
        tokio::time::sleep(Duration::from_millis(200)).await;
        let last = client.snapshot().await?;
        check(calls.get() == 0, "恢复入口自动发出了模型请求")?;
        check(
            serde_json::to_value(&first.sessions)?
                == serde_json::to_value(&last.sessions)?,
            "恢复观察期间会话历史发生改变",
        )?;
        Ok(last)
    })
    .await;
    let closed = close(&app, client.as_ref()).await;
    drop(client);
    closed?;
    check(calls.get() == 0, "恢复应用排空时发出了模型请求")?;
    Ok((disk, observed?))
}

async fn close(app: &Application, client: Option<&Client>) -> Result<()> {
    let client_closed = match client {
        Some(client) if client.shutdown_result().is_some() => {
            client.shutdown_result().unwrap()
        }
        Some(client) => {
            tokio::time::timeout(Duration::from_secs(3), client.shutdown())
                .await
                .map_err(|_| Error::Protocol("协调器排空超时".into()))
                .and_then(|r| r)
        }
        None => Ok(()),
    };
    if client_closed.is_err() {
        app.cancellation().cancel();
    }
    let app_closed =
        tokio::time::timeout(Duration::from_secs(3), app.shutdown())
            .await
            .map_err(|_| Error::Protocol("应用排空超时".into()))
            .and_then(|r| r.map_err(|e| Error::Protocol(format!("{e:?}"))));
    check(app.executor().live_endpoints() == 0, "排空后仍有端点存活")?;
    app_closed?;
    client_closed
}

async fn scenario(prefix: String, cut: Cut) {
    let root = tempfile::tempdir().expect("创建隔离临时目录");
    let path = root.path().join("source");
    let (journal, snapshot) = Journal::open(&path).expect("打开临时文件");
    let app = Application::new();
    let gate = Gate::new(path.clone(), cut, prefix.clone());
    let probe = Rc::new(Probe::default());
    let mut client = None;
    let observed = bounded(async {
        app.start()
            .await
            .map_err(|e| Error::Protocol(e.to_string()))?;
        policy::install(&app, gate.clone()).await?;
        let model: Rc<dyn Model> = Rc::new(model::TestModel {
            prefix: prefix.clone(),
            cut,
            probe: probe.clone(),
        });
        client = Some(
            start_in_application(
                app.clone(),
                config(),
                BTreeMap::from([("test".into(), model)]),
                Tools::in_application(app.clone()),
                journal,
                snapshot,
            )?
            .runtime,
        );
        Ok(())
    })
    .await;
    let observed = match observed {
        Ok(()) => match client.as_ref() {
            Some(client) => {
                observe(client, root.path(), &prefix, &gate, &probe).await
            }
            None => Err(Error::Interrupted),
        },
        Err(error) => Err(error),
    };
    // 运行期失败一律先释放双方，再尝试协调器与应用两层排空。
    gate.release.cancel();
    probe.release.cancel();
    let closed = close(&app, client.as_ref()).await;
    drop(client);
    let reopened = Journal::open(&path);
    // 严格资源断言优先；业务 Io 导致 Faulted 也须由真实测试揭示。
    assert_eq!(app.executor().live_endpoints(), 0);
    let (journal, restored) = reopened.expect("原 source 锁须可重新打开");
    drop(journal);
    match (&closed, cut) {
        (Err(error), Cut::ToolReceipts) if *error == expected(&prefix) => {}
        _ => closed.expect("应用及协调器须完成资源排空"),
    }
    let seen = observed.expect("须观察到指定请求切点及最终结果");
    assert_eq!(gate.hits.get(), 1);
    assert!(gate.fired.get());
    match cut {
        Cut::Prepared => {
            prepared(&seen.final_snapshot, &seen, &prefix);
            prepared(&restored, &seen, &prefix);
            unchanged(&seen.final_snapshot, &restored, &seen);
            let (_, recovered) =
                recover(&path).await.expect("完成历史须可独立恢复");
            prepared(&recovered, &seen, &prefix);
            unchanged(&restored, &recovered, &seen);
            let requests = probe.requests.borrow();
            let contains_input = |r: &&ModelRequest| {
                r.messages
                    .iter()
                    .filter(|m| {
                        m.role == "user"
                            && original(m) == format!("{prefix}插话")
                    })
                    .count()
                    == 1
            };
            assert_eq!(requests.iter().filter(contains_input).count(), 1);
            assert!(requests.len() == 1 || requests.len() == 2);
            if requests.len() == 2 {
                assert!(probe.cancelled.get());
            }
        }
        Cut::ToolReceipts => {
            assert_eq!(probe.requests.borrow().len(), 1);
            assert!(probe.cancelled.get());
            assert_eq!(gate.writes.get(), seen.writes);
            payload(&seen.held, &seen, &prefix);
            let disk = seen.disk.as_ref().expect("须复制原始文件");
            let recovered = seen.recovered.as_ref().expect("须独立恢复");
            payload(disk, &seen, &prefix);
            payload(recovered, &seen, &prefix);
            unchanged(disk, recovered, &seen);
            unchanged(disk, &restored, &seen);
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 4, max_shrink_iters: 0, ..ProptestConfig::default()
    })]
    #[test]
    fn message_before_request_prepared_ack_consumed_by_begin(
        prefix in "[a-z一-龥]{1,20}",
    ) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all().build().expect("创建本地运行时");
        runtime.block_on(tokio::task::LocalSet::new().run_until(
            scenario(prefix, Cut::Prepared),
        ));
    }
    #[test]
    fn interrupted_tool_batch_policy_ack_io_stops_continuation(
        prefix in "[a-z一-龥]{1,20}",
    ) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all().build().expect("创建本地运行时");
        runtime.block_on(tokio::task::LocalSet::new().run_until(
            scenario(prefix, Cut::ToolReceipts),
        ));
    }
}
