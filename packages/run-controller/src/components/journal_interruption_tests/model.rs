//! 首请求真实取消后才结束；准备切点允许后端完全跳过旧请求。
use super::*;
use tokio::sync::mpsc;

/// 本组私有测试共享的模型观察及兜底释放信号。
#[derive(Default)]
pub(super) struct Probe {
    pub(super) requests: RefCell<Vec<ModelRequest>>,
    pub(super) entered: Notify,
    pub(super) cancelled: Cell<bool>,
    pub(super) release: CancellationToken,
}

/// 私有模型按输入内容区分准备切点的新旧请求。
pub(super) struct TestModel {
    pub(super) prefix: String,
    pub(super) cut: Cut,
    pub(super) probe: Rc<Probe>,
}
impl Model for TestModel {
    fn generate(
        &self,
        request: ModelRequest,
        events: mpsc::Sender<ModelEvent>,
        cancel: CancellationToken,
    ) -> LocalFuture<Result<()>> {
        let has_input = request.messages.iter().any(|m| {
            m.role == "user" && original(m) == format!("{}插话", self.prefix)
        });
        let first = self.probe.requests.borrow().is_empty();
        self.probe.requests.borrow_mut().push(request);
        let probe = self.probe.clone();
        let prefix = self.prefix.clone();
        let cut = self.cut;
        Box::pin(async move {
            match cut {
                Cut::Prepared if !has_input => {
                    tokio::select! {
                        _ = cancel.cancelled() => probe.cancelled.set(true),
                        _ = probe.release.cancelled() => {}
                    }
                    Err(Error::Cancelled)
                }
                Cut::ToolReceipts if first => {
                    emit(
                        &events,
                        ModelEvent::Text(format!("{prefix}部分正文")),
                    )
                    .await?;
                    for call in calls(&prefix) {
                        emit(&events, ModelEvent::Call(call)).await?;
                    }
                    emit(&events, ModelEvent::Replay(replay(&prefix))).await?;
                    probe.entered.notify_one();
                    tokio::select! {
                        _ = cancel.cancelled() => probe.cancelled.set(true),
                        _ = probe.release.cancelled() => {
                            return Err(Error::Cancelled);
                        }
                    }
                    emit(&events, ModelEvent::UsageDetails(usage(&prefix)))
                        .await?;
                    emit(&events, ModelEvent::Finished).await
                }
                _ => {
                    emit(&events, ModelEvent::Text(format!("{prefix}完成")))
                        .await?;
                    emit(&events, ModelEvent::Finished).await
                }
            }
        })
    }
}

async fn emit(
    events: &mpsc::Sender<ModelEvent>,
    event: ModelEvent,
) -> Result<()> {
    events.send(event).await.map_err(|_| Error::Cancelled)
}

/// 私有断言共用原调用数据，保持两个调用的顺序和身份。
pub(super) fn calls(prefix: &str) -> Vec<ToolCall> {
    (0..2)
        .map(|n| ToolCall {
            id: format!("{prefix}-call-{n}"),
            name: "tools.list".into(),
            arguments: serde_json::json!({}),
        })
        .collect()
}

/// 私有合法续写信封，opaque 保持生成的原值。
pub(super) fn replay(prefix: &str) -> ModelReplay {
    ModelReplay {
        domain: format!("{prefix}-domain"),
        items: vec![serde_json::json!({
            "type": "reasoning", "opaque": prefix,
        })],
        summary: vec![format!("{prefix}摘要")],
    }
}

/// 私有供应商绝对用量，供文件及恢复断言复用。
pub(super) fn usage(prefix: &str) -> ModelUsage {
    ModelUsage {
        input: prefix.chars().count() as u64 + 20,
        output: 9,
        cache_read: Some(2),
        cache_write: Some(3),
        reasoning: Some(4),
    }
}

/// 私有恢复计数模型；任意误续请求都会增加计数。
pub(super) struct RecoveryModel(pub(super) Rc<Cell<usize>>);
impl Model for RecoveryModel {
    fn generate(
        &self,
        _: ModelRequest,
        events: mpsc::Sender<ModelEvent>,
        _: CancellationToken,
    ) -> LocalFuture<Result<()>> {
        self.0.set(self.0.get() + 1);
        Box::pin(async move { emit(&events, ModelEvent::Finished).await })
    }
}
