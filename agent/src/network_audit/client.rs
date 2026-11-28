//! 受管调用边缘：begin确认后才运行HTTP future，终态随后提交。
use super::*;
use std::{cell::RefCell, future::Future, rc::Rc};

tokio::task_local! { static CORRELATION: Correlation; }
/// 当前调用明确继承的来源；缺少来源保持空值。
pub fn correlation() -> Correlation {
    CORRELATION.try_with(Clone::clone).unwrap_or_default()
}
/// 跨spawn_local边界时必须显式包装此future，避免来源串到其他请求。
pub async fn correlate<T>(source: Correlation, future: impl Future<Output = T>) -> T {
    CORRELATION.scope(source, future).await
}

/// 单次传输的计数器；只累计计数，内存与响应长度无关。
#[derive(Clone, Default)]
pub struct Meter(Rc<RefCell<Progress>>);
impl Meter {
    /// 响应头到达，禁止传入任何头值。
    pub fn headers(&self, status: u16) {
        let mut progress = self.0.borrow_mut();
        progress.status = Some(status);
        progress.phase = "response_body".into();
    }
    /// 已经从原HTTP流消费的字节，计数不改变流内容。
    pub fn chunk(&self, bytes: usize) {
        let mut progress = self.0.borrow_mut();
        progress.chunks = progress.chunks.saturating_add(1);
        progress.received_bytes = progress.received_bytes.saturating_add(bytes as u64);
    }
}
/// 公开受管客户端；复用现有Application，禁止另建隐藏Runtime。
#[derive(Clone)]
pub struct Client {
    application: Application,
}
impl Client {
    /// 可信检视入口；每页查询复用同一core权限边界，零额外HTTP。
    pub async fn page(&self, after: u64, limit: u32) -> Result<Page> {
        let scope = self
            .application
            .scope("network.inspect", vec![INTERFACE.into()])
            .await
            .map_err(bridge)?;
        let result = async {
            let object = scope.require(INTERFACE).await.map_err(bridge)?;
            NetworkAuditClient::new(object, scope.context())
                .map_err(bridge)?
                .page(after, limit)
                .await
                .map_err(bridge)?
                .map_err(|_| Error::Io("network audit page unavailable".into()))
        }
        .await;
        let cleanup = scope.close().await.map_err(bridge);
        result.and_then(|page| cleanup.map(|_| page))
    }
    /// Provider在原策略判定后追加决定，失败保持可查询gap。
    pub async fn retry(&self, source: &Correlation, decision: RetryDecision) -> Result<()> {
        let Some(request) = source.request else {
            return Ok(());
        };
        let scope = self
            .application
            .scope("network.retry", vec![INTERFACE.into()])
            .await
            .map_err(bridge)?;
        let result = async {
            let object = scope.require(INTERFACE).await.map_err(bridge)?;
            let client = NetworkAuditClient::new(object, scope.context()).map_err(bridge)?;
            client
                .retry(request, source.attempt, decision)
                .await
                .map_err(bridge)?
                .map_err(|_| Error::NetworkAuditAfterSend)
        }
        .await;
        let cleanup = scope.close().await.map_err(bridge);
        result.and(cleanup)
    }
    /// 调用前宿主须安装network.audit/v1。
    pub fn new(application: Application) -> Self {
        Self { application }
    }
    /// 每次真正HTTP请求独立调用；在重试循环内部调用此方法。
    /// endpoint只提取协议标签，原URL及哈希都不会进入审计。
    pub async fn observe<T, F: Future<Output = Result<T>>>(
        &self,
        purpose: Purpose,
        endpoint: &str,
        operation: impl FnOnce(Meter) -> F,
    ) -> Result<T> {
        let route = reqwest::Url::parse(endpoint)
            .ok()
            .map(|url| url.scheme().to_owned())
            .unwrap_or_default();
        let scope = self
            .application
            .scope("network.request", vec![INTERFACE.into()])
            .await
            .map_err(bridge)?;
        let result = async {
            let object = scope.require(INTERFACE).await.map_err(bridge)?;
            let client = NetworkAuditClient::new(object, scope.context()).map_err(bridge)?;
            let mode = client.mode().await.map_err(bridge)?;
            let begin = client
                .begin(Start {
                    purpose,
                    route,
                    correlation: correlation(),
                    sent_bytes: None,
                })
                .await
                .map_err(bridge)?;
            let id = match begin {
                Ok(id) => Some(id),
                Err(_) if mode == Mode::BestEffort => None,
                Err(_) => return Err(Error::NetworkAuditBeforeSend),
            };
            let meter = Meter::default();
            meter.0.borrow_mut().phase = "response_headers".into();
            let result = operation(meter.clone()).await;
            if let Some(id) = id {
                let progress = meter.0.borrow().clone();
                let finished = client
                    .finish(id, outcome(&result), progress)
                    .await
                    .map_err(bridge)?;
                if finished.is_err() && mode == Mode::Required {
                    return result.and_then(|_| Err(Error::NetworkAuditAfterSend));
                }
            }
            result
        }
        .await;
        let cleanup = scope.close().await.map_err(bridge);
        result.and_then(|value| cleanup.map(|_| value))
    }
}
/// 可选原生适配器注入点；正式宿主始终注入Client，独立编解码测试可省略。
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
fn outcome<T>(result: &Result<T>) -> Outcome {
    match result {
        Ok(_) => Outcome::Completed,
        Err(Error::Cancelled) => Outcome::Cancelled,
        Err(Error::ModelHttp { .. }) => Outcome::HttpRejected,
        Err(Error::ModelTransport { .. }) => Outcome::Transport,
        Err(Error::ModelTimeout { .. }) => Outcome::Timeout,
        Err(_) => Outcome::Protocol,
    }
}
