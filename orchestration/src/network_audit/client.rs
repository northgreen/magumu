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
pub fn correlation() -> Correlation {
    super::old_link(neutral::correlation()).expect("外围关联由显式主体转换产生")
}
pub async fn correlate<T>(
    source: Correlation,
    future: impl Future<Output = T>,
) -> T {
    neutral::correlate(crate::model_bridge::dto::audit(source), future).await
}
#[derive(Clone, Default)]
pub struct Meter(neutral::Meter);
impl Meter {
    pub fn progress(&self) -> Progress {
        project(self.0.progress()).expect("固定审计进度投影")
    }
    pub async fn frame(&self, bytes: &[u8]) {
        self.0.frame(bytes).await;
    }
    pub fn capturing(&self) -> bool {
        self.0.capturing()
    }
    pub async fn json(&self, direction: Direction, bytes: &[u8]) {
        self.0
            .json(project(direction).expect("固定审计方向投影"), bytes)
            .await;
    }
    pub async fn value(&self, direction: Direction, value: &serde_json::Value) {
        self.0
            .value(project(direction).expect("固定审计方向投影"), value)
            .await;
    }
    pub fn headers(&self, status: u16) {
        self.0.headers(status);
    }
    pub fn chunk(&self, bytes: usize) {
        self.0.chunk(bytes);
    }
}
#[derive(Clone)]
pub struct Client {
    application: Application,
}
impl Client {
    pub(crate) fn application(&self) -> Application {
        self.application.clone()
    }
    pub fn new(application: Application) -> Self {
        Self { application }
    }
    pub async fn page(&self, after: u64, limit: u32) -> Result<Page> {
        self.inspect(
            move |client| async move { client.page(after, limit).await },
        )
        .await
    }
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
