//! 独立于tracing的有界网络生命周期审计。
//!
//! 每次begin持有core清理回执；显式finish缺席时收尾为Interrupted。
//! 元数据入口排除URL、头和正文，第三方自发IO未受此组件强制拦截。
mod content;
mod redaction;
mod store;
mod stream_capture;
mod types;
use crate::{Application, Error, Result};
use composition_compat::{TypedEffect, component_interface};
pub use content::{
    BodyPage, BodyPart, CaptureMode, CaptureSettings, Direction,
};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};
pub use types::*;
/// 与宿主日志共用的凭据登记表，日志开关不影响登记。
pub type SecretRegistry = Arc<std::sync::RwLock<Vec<String>>>;

/// 固定公开组件身份，可供MCP/OAuth消费者声明依赖。
pub const INTERFACE: &str = "model.network.audit/v1";

/// 审计设置；宿主注入存储根，配置本身无法重定向任意文件。
#[derive(
    Clone, Debug, serde::Serialize, serde::Deserialize, schemars::JsonSchema,
)]
#[serde(default, deny_unknown_fields)]
#[schemars(extend("examples" = [{
    "mode": "best_effort", "max_records": 1024, "retention_ms": 86400000
}]))]
pub struct Settings {
    /// 显式、限用途的JSON结构投影采集；默认关闭。
    #[serde(default)]
    pub capture: CaptureSettings,
    /// best_effort继续请求并显示缺口；required在发送前拒绝缺失开始记录。
    pub mode: Mode,
    /// 保留元数据记录数量，1..4096；每条至多4096字节。
    #[schemars(range(min = 1, max = 4096))]
    pub max_records: u32,
    /// 终态记录保留毫秒数，1..604800000（七天）。
    #[schemars(range(min = 1, max = 604800000))]
    pub retention_ms: u64,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            capture: CaptureSettings::default(),
            mode: Mode::BestEffort,
            max_records: 1024,
            retention_ms: 86_400_000,
        }
    }
}
impl Settings {
    /// 与Schema相同的范围校验；零值和过大容量拒绝。
    pub fn validate(&self) -> Result<()> {
        self.capture.validate()?;
        if !(1..=4096).contains(&self.max_records)
            || !(1..=604_800_000).contains(&self.retention_ms)
        {
            return Err(Error::Configuration("network_audit范围无效".into()));
        }
        Ok(())
    }
}

#[derive(Clone)]
struct Shared {
    data: Arc<Mutex<store::Store>>,
    slots: Arc<tokio::sync::Semaphore>,
}
impl Shared {
    fn new(store: store::Store) -> Self {
        Self {
            data: Arc::new(Mutex::new(store)),
            slots: Arc::new(tokio::sync::Semaphore::new(32)),
        }
    }
}
/// 审计权威；磁盘操作在有界阻塞任务内串行，原始网络字节从未进入存储。
#[derive(composition_host::Component)]
pub struct NetworkAudit {
    #[input]
    store: Shared,
    #[input]
    mode: Mode,
    #[input]
    admission: Arc<tokio::sync::Semaphore>,
    #[input]
    rejected: Arc<std::sync::atomic::AtomicU64>,
}
#[component_interface(namespace = "model.network", name = "audit", version = 1)]
impl NetworkAudit {
    /// 取得显式内容方式；结构模式始终隐藏全部字符串。
    pub async fn capture_mode(
        &self,
    ) -> composition_compat::Result<CaptureMode> {
        Ok(work(self.store.clone(), |store| Ok(store.capture_mode()))
            .await
            .unwrap_or_default())
    }
    /// 登记后续传输使用的凭据，永远不返回原值或输出Debug。
    pub async fn register_secret(
        &self,
        secret: String,
    ) -> composition_compat::Result<std::result::Result<(), Failure>> {
        Ok(
            work(self.store.clone(), |store| store.register_secret(secret))
                .await,
        )
    }
    /// 完整SSE协议重组后才脱敏保存；原始帧永远不写磁盘。
    pub async fn capture_stream(
        &self,
        id: u64,
        frames: Vec<Vec<u8>>,
    ) -> composition_compat::Result<std::result::Result<(), Failure>> {
        Ok(work(self.store.clone(), move |store| {
            store.capture_stream(id, frames)
        })
        .await)
    }
    /// 取得指定保留记录；过期或已淘汰明确Stale。
    pub async fn record(
        &self,
        id: u64,
    ) -> composition_compat::Result<std::result::Result<Record, Failure>> {
        Ok(work(self.store.clone(), move |store| store.record(id)).await)
    }
    /// 是否显式授权此用途的结构投影，调用者可据此跳过序列化开销。
    pub async fn captures(
        &self,
        purpose: Purpose,
    ) -> composition_compat::Result<bool> {
        Ok(
            work(self.store.clone(), move |store| Ok(store.captures(purpose)))
                .await
                .unwrap_or(false),
        )
    }
    /// 仅接受有界完整JSON，在权威侧脱敏；半帧失败只标gap。
    pub async fn capture(
        &self,
        id: u64,
        direction: Direction,
        bytes: Vec<u8>,
    ) -> composition_compat::Result<std::result::Result<(), Failure>> {
        Ok(work(self.store.clone(), move |store| {
            store.capture(id, direction, &bytes)
        })
        .await)
    }
    /// 标记无法安全投影的内容，不接受任何原始正文。
    pub async fn content_gap(
        &self,
        id: u64,
    ) -> composition_compat::Result<std::result::Result<(), Failure>> {
        Ok(work(self.store.clone(), move |store| store.content_gap(id)).await)
    }
    /// 按块读取安全投影，最多一个16KiB块。
    pub async fn body(
        &self,
        id: u64,
        index: u32,
    ) -> composition_compat::Result<std::result::Result<BodyPage, Failure>>
    {
        Ok(work(self.store.clone(), move |store| store.body(id, index)).await)
    }
    /// 持久化开始记录，返回作用域清理回执。required失败时ID缺席。
    pub async fn begin(
        &self,
        start: Start,
    ) -> composition_compat::Result<
        TypedEffect<std::result::Result<u64, Failure>>,
    > {
        tracing::debug!(event = "model_audit_domain", phase = "begin",
            thread = ?std::thread::current().id(), "审计权威执行域事实");
        #[cfg(test)]
        if review_tests::BEGIN_OUTER_FAILURE.replace(false) {
            self.rejected
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            return Err(composition_compat::Error::InvalidOperation(
                "injected audit begin transport failure".into(),
            ));
        }
        let result = self.begin_record(start).await;
        let store = self.store.clone();
        let id = result.as_ref().ok().copied();
        Ok(TypedEffect::new(
            result,
            Box::new(move |_| {
                Box::pin(async move {
                    if let Some(id) = id {
                        work(store, move |store| {
                            store.finish(
                                id,
                                Outcome::Interrupted,
                                Progress::default(),
                            )
                        })
                        .await
                        .map_err(|_| {
                            composition_compat::Error::InvalidOperation(
                                "network audit cleanup failed".into(),
                            )
                        })?;
                    }
                    Ok(())
                })
            }),
        ))
    }
    /// 保存终态；后续清理回执只检查既有终态，避免重复写入。
    pub async fn finish(
        &self,
        id: u64,
        outcome: Outcome,
        progress: Progress,
    ) -> composition_compat::Result<std::result::Result<(), Failure>> {
        if !matches!(
            progress.phase.as_str(),
            "" | "response_headers" | "response_body"
        ) {
            return Ok(Err(Failure::InvalidMetadata));
        }
        tracing::debug!(event = "model_audit_domain", phase = "finish",
            thread = ?std::thread::current().id(), "审计权威执行域事实");
        Ok(work(self.store.clone(), move |store| {
            store.finish(id, outcome, progress)
        })
        .await)
    }
    /// 分页查询；纯读取，不发HTTP请求。limit必须为1..100。
    pub async fn page(
        &self,
        after: u64,
        limit: u32,
    ) -> composition_compat::Result<std::result::Result<Page, Failure>> {
        if !(1..=100).contains(&limit) {
            return Ok(Err(Failure::InvalidMetadata));
        }
        let result =
            work(self.store.clone(), move |store| store.page(after, limit))
                .await
                .map(|mut page| {
                    page.gaps = page.gaps.saturating_add(
                        self.rejected
                            .load(std::sync::atomic::Ordering::Relaxed),
                    );
                    page
                });
        Ok(result)
    }
    /// 宿主失败策略；调用者在begin失败后据此决定发送边界。
    pub fn mode(&self) -> composition_compat::Result<Mode> {
        Ok(self.mode)
    }
    /// 更新真实尝试的重试决定；未知attempt显式Stale。
    pub async fn retry(
        &self,
        request: u64,
        attempt: u32,
        decision: RetryDecision,
    ) -> composition_compat::Result<std::result::Result<(), Failure>> {
        Ok(work(self.store.clone(), move |store| {
            store.retry(request, attempt, decision)
        })
        .await)
    }
}
impl NetworkAudit {
    async fn begin_record(
        &self,
        start: Start,
    ) -> std::result::Result<u64, Failure> {
        let admission = self.admission.clone().try_acquire_owned();
        let Ok(_permit) = admission else {
            return self.reject(Failure::Capacity).await;
        };
        if start.correlation.subject.as_ref().is_some_and(|subject| {
            subject.tag.is_empty()
                || subject.tag.len() > 64
                || !subject.tag.bytes().all(|b| {
                    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.')
                })
                || subject.id.is_empty()
                || subject.id.len() > 256
                || subject.id.chars().any(char::is_control)
                || crate::credentials::redact(&subject.id) != subject.id
        }) || !matches!(start.route.as_str(), "http" | "https")
            || start.correlation.project.as_ref().is_some_and(|v| {
                v.len() > 128 || !v.bytes().all(|b| b.is_ascii_hexdigit())
            })
        {
            return self.reject(Failure::InvalidMetadata).await;
        }
        let result =
            work(self.store.clone(), move |store| store.begin(start)).await;
        if let Err(failure) = result {
            return self.reject(failure).await;
        }
        result
    }
    async fn reject(
        &self,
        failure: Failure,
    ) -> std::result::Result<u64, Failure> {
        self.rejected
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Err(failure)
    }
}
async fn work<T: Send + 'static>(
    store: Shared,
    operation: impl FnOnce(&mut store::Store) -> std::result::Result<T, Failure>
    + Send
    + 'static,
) -> std::result::Result<T, Failure> {
    // 后端最多32项已接受阻塞工作；终态等待空位，禁止因队列满而丢回执。
    let permit = store
        .slots
        .clone()
        .acquire_owned()
        .await
        .map_err(|_| Failure::Capacity)?;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let mut store = store.data.lock().map_err(|_| Failure::Storage)?;
        operation(&mut store)
    })
    .await
    .map_err(|_| Failure::Storage)?
}

/// 安装独立审计owner。root=None仅供内存宿主/测试，持久宿主必须注入路径。
pub async fn install(
    application: &Application,
    settings: Settings,
    root: Option<PathBuf>,
) -> Result<()> {
    install_with_secrets(
        application,
        settings,
        root,
        Arc::new(std::sync::RwLock::new(vec![])),
    )
    .await
}
/// 复用宿主凭据登记，动态Provider/OAuth登记立即用于后续落盘脱敏。
pub async fn install_with_secrets(
    application: &Application,
    settings: Settings,
    root: Option<PathBuf>,
    secrets: SecretRegistry,
) -> Result<()> {
    settings.validate()?;
    let mode = settings.mode;
    let store = tokio::task::spawn_blocking(move || {
        store::Store::open(settings, root).with_secrets(secrets)
    })
    .await
    .map_err(|_| Error::Io("network audit startup failed".into()))?;
    application
        .install::<NetworkAudit>(NetworkAuditInputs {
            store: Shared::new(store),
            mode,
            admission: Arc::new(tokio::sync::Semaphore::new(32)),
            rejected: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        })
        .await
        .map_err(bridge)?;
    Ok(())
}
/// 低层内存宿主的默认装配；已发布服务保持原配置和owner。
pub async fn ensure(application: &Application) -> Result<()> {
    if application
        .provider(INTERFACE)
        .await
        .map_err(bridge)?
        .is_none()
    {
        install(application, Settings::default(), None).await?;
    }
    Ok(())
}
fn bridge(_: composition_compat::Error) -> Error {
    Error::Protocol("network audit component failed".into())
}

mod client;
#[cfg(test)]
mod review_tests;
pub(crate) use client::next_request;
pub use client::{Client, Meter, correlate, correlation, observe};
