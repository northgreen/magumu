//! 事故回归：投影计数跨越整秒，业务状态保持静止。
use crate::*;
use std::{cell::Cell, collections::BTreeMap, rc::Rc, time::Duration};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

struct SlowInspectionModel {
    counts: Rc<Cell<usize>>,
    delay_next: Rc<Cell<bool>>,
}

impl Model for SlowInspectionModel {
    fn generate(
        &self,
        _: ModelRequest,
        _: mpsc::Sender<ModelEvent>,
        _: CancellationToken,
    ) -> LocalFuture<Result<()>> {
        panic!("只读检视不能调用模型生成")
    }

    fn token_input(
        &self,
        input: &TokenInput,
    ) -> Result<crate::model::token_estimate::Input> {
        self.counts.set(self.counts.get() + 1);
        // core计数调用此同步入口；仅在事故回归中模拟首次慢计数。
        if self.delay_next.replace(false) {
            std::thread::sleep(Duration::from_millis(1_100));
        }
        crate::model::token_estimate::Input::portable(input)
    }
}

#[tokio::test]
async fn crossing_wall_clock_seconds_keeps_prompt_snapshot() {
    tokio::task::LocalSet::new()
        .run_until(crossing_seconds())
        .await;
}

async fn crossing_seconds() {
    let root = tempfile::tempdir().unwrap();
    let counts = Rc::new(Cell::new(0));
    let delay_next = Rc::new(Cell::new(true));
    let models: Models = BTreeMap::from([(
        "test".into(),
        Rc::new(SlowInspectionModel {
            counts: counts.clone(),
            delay_next: delay_next.clone(),
        }) as Rc<dyn Model>,
    )]);
    let client = start(
        AgentSettings::demo(),
        models,
        Tools::default(),
        Journal::memory(),
        Snapshot::default(),
    )
    .unwrap()
    .client;
    let agent = client
        .command(Command::CreateAgent {
            name: "inspection-clock-regression".into(),
            role: "reviewer".into(),
            model: "test".into(),
            workspace: root.path().into(),
        })
        .await
        .unwrap();
    client.durable_snapshot().await.unwrap();
    let before = client.snapshot().await.unwrap();
    let request = ContextInspectionRequest { agent, draft: None };

    let first = client.inspect_context(request.clone()).await.unwrap();
    let once = counts.get();
    delay_next.set(true);
    let second = client.inspect_context(request).await.unwrap();

    assert!(once > 0, "必须实际执行跨秒计数");
    assert_eq!(counts.get(), once * 2, "时钟变化不能触发重试");
    assert!(first.problem.is_none());
    assert!(second.problem.is_none());
    assert_eq!(
        first.request.unwrap().messages,
        second.request.unwrap().messages
    );
    let after = client.snapshot().await.unwrap();
    assert_eq!(before.sequence, after.sequence);
    assert!(after.runs.is_empty());
    client.shutdown().await.unwrap();
}

#[tokio::test]
async fn registered_provider_freezes_its_model_layer_before_inspection() {
    tokio::task::LocalSet::new()
        .run_until(registered_model_layer())
        .await;
}

async fn registered_model_layer() {
    let root = tempfile::tempdir().unwrap();
    let client = start(
        AgentSettings::demo(),
        BTreeMap::from([("test".into(), Rc::new(DemoModel) as Rc<dyn Model>)]),
        Tools::default(),
        Journal::memory(),
        Snapshot::default(),
    )
    .unwrap()
    .client;
    let agent = client
        .command(Command::CreateAgent {
            name: root.path().file_name().unwrap().to_string_lossy().into(),
            role: "reviewer".into(),
            model: "test".into(),
            workspace: root.path().into(),
        })
        .await
        .unwrap();
    let request = ContextInspectionRequest { agent, draft: None };
    let before = client.inspect_context(request.clone()).await.unwrap();
    let provider: ProviderConfig = serde_json::from_value(serde_json::json!({
        "name": "registered",
        "adapter": "openai-chat-completions",
        "endpoint": "http://127.0.0.1:9",
        "models": [{
            "name": "new",
            "model": "gpt-4.1",
            "context_length": 128000,
            "output_reserve": 1024
        }]
    }))
    .unwrap();
    let alias = provider.model_id(&provider.models[0]);
    crate::components::model::install(
        &client.application(),
        BTreeMap::from([(alias.clone(), Rc::new(DemoModel) as Rc<dyn Model>)]),
    )
    .await
    .unwrap();
    client
        .command(Command::RegisterProvider(Box::new(provider.into())))
        .await
        .unwrap();
    client
        .command(Command::ChangeModel {
            agent,
            model: alias,
        })
        .await
        .unwrap();
    let after = client.inspect_context(request).await.unwrap();
    let before = before.request.unwrap();
    let after = after.request.unwrap();
    let model = crate::runtime_prompt::model_section("gpt-4.1").unwrap();
    assert!(after.messages[0].content.contains(&model.text));
    let date = |request: &ModelRequest| {
        request
            .messages
            .last()
            .unwrap()
            .content
            .lines()
            .find(|line| line.starts_with("UTC 日期："))
            .unwrap()
            .to_owned()
    };
    assert_eq!(date(&before), date(&after));
    client.shutdown().await.unwrap();
}
