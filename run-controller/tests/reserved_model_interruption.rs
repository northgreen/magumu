//! 提供者返回业务错误值时，宿主插话状态继续由真实输入登记决定。
use magumu_run_controller::*;
use proptest::prelude::*;
use std::{cell::Cell, collections::BTreeMap, rc::Rc, time::Duration};
use tokio_util::sync::CancellationToken;

struct ReservedErrorModel(Rc<Cell<usize>>);
impl Model for ReservedErrorModel {
    fn generate(
        &self,
        _request: ModelRequest,
        _events: tokio::sync::mpsc::Sender<ModelEvent>,
        _cancel: CancellationToken,
    ) -> LocalFuture<Result<()>> {
        self.0.set(self.0.get() + 1);
        Box::pin(async { Err(Error::RequestInterrupted) })
    }
}

async fn scenario(prefix: String) {
    let root = tempfile::tempdir().unwrap();
    let calls = Rc::new(Cell::new(0));
    let app = Application::new();
    app.start().await.unwrap();
    let mut config = AgentSettings::demo();
    config.max_steps = Some(3);
    config.context_limit = 1_000_000;
    // 仅验证中断来源；临时目录的宿主余量不注入额外资源提醒。
    config.resources.filesystem_floor_bytes =
        std::num::NonZeroU64::new(1).unwrap();
    let client = start_in_application(
        app.clone(),
        config,
        BTreeMap::from([(
            "test".into(),
            Rc::new(ReservedErrorModel(calls.clone())) as Rc<dyn Model>,
        )]),
        Tools::in_application(app.clone()),
        Journal::memory(),
        Snapshot::default(),
    )
    .unwrap()
    .client;
    let observed = tokio::time::timeout(Duration::from_secs(10), async {
        let mut events = client.subscribe();
        let agent = client
            .command(Command::CreateAgent {
                name: prefix.clone(),
                role: "implementer".into(),
                model: "test".into(),
                workspace: root.path().into(),
            })
            .await?;
        let turn = client
            .command(Command::SendMessage {
                agent,
                text: prefix.clone(),
                blocks: vec![],
            })
            .await?;
        loop {
            let snapshot = client.snapshot().await?;
            let owner = &snapshot.agents[&agent];
            if owner.current.is_none() && owner.queue.is_empty() {
                return Ok::<_, Error>((snapshot, agent, turn));
            }
            events.recv().await.map_err(|error| {
                Error::Protocol(format!("模型保留错误观察失败：{error}"))
            })?;
        }
    })
    .await;
    if !matches!(observed, Ok(Ok(_))) {
        app.cancellation().cancel();
    }
    let closed =
        tokio::time::timeout(Duration::from_secs(3), client.shutdown()).await;
    if !matches!(closed, Ok(Ok(()))) {
        app.cancellation().cancel();
    }
    let app_closed =
        tokio::time::timeout(Duration::from_secs(3), app.shutdown()).await;
    closed.unwrap().unwrap();
    app_closed.unwrap().unwrap();
    assert_eq!(app.executor().live_endpoints(), 0);
    let (snapshot, agent, turn) = observed.unwrap().unwrap();
    assert_eq!(calls.get(), 1, "模型错误值不能触发无输入续请求");
    assert!(snapshot.interjections.is_empty());
    let run = snapshot.runs.values().find(|run| run.task == turn).unwrap();
    assert_eq!(run.requests.len(), 1);
    assert!(matches!(run.requests[0].failure, Some(Error::Protocol(_))));
    assert!(matches!(run.error, Some(Error::Protocol(_))));
    let messages =
        &snapshot.sessions[&snapshot.agents[&agent].session].messages;
    assert_eq!(messages.len(), 1, "{messages:?}");
    assert_eq!(messages[0].role, "user");
    assert_eq!(messages[0].content, prefix);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(4))]
    #[test]
    fn provider_error_cannot_impersonate_host_interjection(
        prefix in "[a-z一-龥]{1,20}",
    ) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all().build().unwrap();
        runtime.block_on(tokio::task::LocalSet::new().run_until(scenario(prefix)));
    }
}
