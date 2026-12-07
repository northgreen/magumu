//! 业务关联和旧客户端门面；真实审计生命周期沿中立服务。
use super::*;
use std::{cell::RefCell, future::Future, rc::Rc};
#[path = "client_inspection.rs"]
mod inspection;
pub(crate) fn next_request() -> u64 {
    static NEXT: std::sync::OnceLock<std::sync::atomic::AtomicU64> =
        std::sync::OnceLock::new();
    NEXT.get_or_init(|| {
        std::sync::atomic::AtomicU64::new(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
                .min(u64::MAX as u128) as u64,
        )
    })
    .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}
/// 读取当前 future 显式继承的业务关联，缺席时返回空关联。
pub fn correlation() -> Correlation {
    super::old_link(neutral::correlation()).expect("外围关联由显式主体转换产生")
}
/// 在给定 future 内绑定业务关联；跨 spawn_local 时须显式包装以隔离请求。
pub async fn correlate<T>(
    source: Correlation,
    future: impl Future<Output = T>,
) -> T {
    neutral::correlate(crate::model_bridge::dto::audit(source), future).await
}
#[derive(Clone, Default)]
/// 单次传输的共享进度及有界内容采集句柄，真实采集由模型领域实施。
pub struct Meter(neutral::Meter);
impl Meter {
    /// 返回应用层计数快照，供受管边缘提交到同一审计权威。
    pub fn progress(&self) -> Progress {
        project(self.0.progress()).expect("固定审计进度投影")
    }
    /// 接收完整 SSE JSON 帧；正文模式有界重组，失败以内容缺口表示。
    pub async fn frame(&self, bytes: &[u8]) {
        self.0.frame(bytes).await;
    }
    /// 当前传输用途是否已启用内容采集。
    pub fn capturing(&self) -> bool {
        self.0.capturing()
    }
    /// 提交完整 JSON 供安全投影，坏帧或超过 64KiB 时只标记缺口。
    pub async fn json(&self, direction: Direction, bytes: &[u8]) {
        self.0
            .json(project(direction).expect("固定审计方向投影"), bytes)
            .await;
    }
    /// 有界序列化 JSON 值并交权威脱敏，超额时保留缺口标记。
    pub async fn value(&self, direction: Direction, value: &serde_json::Value) {
        self.0
            .value(project(direction).expect("固定审计方向投影"), value)
            .await;
    }
    /// 记录 HTTP 状态并进入响应正文阶段，输入仅含状态码。
    pub fn headers(&self, status: u16) {
        self.0.headers(status);
    }
    /// 累加从原流消费的块数和字节数，保持响应流内容原样。
    pub fn chunk(&self, bytes: usize) {
        self.0.chunk(bytes);
    }
}
#[derive(Clone)]
/// 复用原 Application 的审计客户端，每次调用沿 core 权限和清理边界执行。
pub struct Client {
    application: Application,
}
impl Client {
    pub(crate) fn application(&self) -> Application {
        self.application.clone()
    }
    /// 绑定已装配审计权威的应用，后续操作在该应用内建立受管作用域。
    pub fn new(application: Application) -> Self {
        Self { application }
    }
    /// 通过可信检视作用域分页读取审计元数据，保持零额外 HTTP。
    pub async fn page(&self, after: u64, limit: u32) -> Result<Page> {
        self.inspect(
            move |client| async move { client.page(after, limit).await },
        )
        .await
    }
    /// 追加已由 Provider 裁决的重试决定，缺少请求身份时直接完成。
    /// 保存沿兼容检视入口执行，权威业务失败映射为 Io，桥接失败为 Protocol。
    pub async fn retry(
        &self,
        source: &Correlation,
        decision: RetryDecision,
    ) -> Result<()> {
        let Some(request) = source.request else {
            return Ok(());
        };
        let attempt = source.attempt;
        self.inspect(move |client| async move {
            client.retry(request, attempt, decision).await
        })
        .await
    }
    /// 为一次真实 HTTP 尝试执行开始确认、operation 及终态确认。
    ///
    /// required 开始失败返回 NetworkAuditBeforeSend 并阻止 operation；
    /// 终态确认失败返回 NetworkAuditAfterSend，调用方须保留发送后语义。
    /// endpoint 仅提取协议标签，正文采集按显式隐私模式处理。
    pub async fn observe<T, F: Future<Output = Result<T>>>(
        &self,
        purpose: Purpose,
        endpoint: &str,
        operation: impl FnOnce(Meter) -> F,
    ) -> Result<T> {
        let original = Rc::new(RefCell::new(None));
        let saved = original.clone();
        let result = neutral::Client::new(self.application.clone())
            .observe(
                project(purpose).map_err(bridge)?,
                endpoint,
                |meter| async move {
                    operation(Meter(meter)).await.map_err(|error| {
                        let neutral = serde_json::to_value(&error)
                            .ok()
                            .and_then(|value| {
                                serde_json::from_value(value).ok()
                            })
                            .unwrap_or_else(|| {
                                magumu_model::Failure::Protocol(
                                    "外围审计用途失败".into(),
                                )
                            });
                        saved.replace(Some(error));
                        neutral
                    })
                },
            )
            .await;
        match result {
            Ok(value) => Ok(value),
            Err(magumu_model::Failure::NetworkAuditBeforeSend) => {
                Err(Error::NetworkAuditBeforeSend)
            }
            Err(magumu_model::Failure::NetworkAuditAfterSend) => {
                Err(Error::NetworkAuditAfterSend)
            }
            Err(error) => Err(original
                .borrow_mut()
                .take()
                .unwrap_or_else(|| error.into())),
        }
    }
}
/// 可选审计注入入口；存在客户端时执行持久屏障，省略时传入默认计数器。
pub async fn observe<T, F: Future<Output = Result<T>>>(
    audit: Option<&Client>,
    purpose: Purpose,
    endpoint: &str,
    operation: impl FnOnce(Meter) -> F,
) -> Result<T> {
    match audit {
        Some(audit) => audit.observe(purpose, endpoint, operation).await,
        None => operation(Meter::default()).await,
    }
}
