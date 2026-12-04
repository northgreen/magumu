//! 旧审计wire兼容门面；持久化、脱敏、容量和采集归独立模型领域。
mod client;
mod content;
mod types;
use crate::{Application, Error, Result};
pub(crate) use client::next_request;
pub use client::{Client, Meter, correlate, correlation, observe};
use composition_compat::{GuestContext, TypedEffect, component_interface};
pub use content::{
    BodyPage, BodyPart, CaptureMode, CaptureSettings, Direction,
};
use magumu_model::network_audit as neutral;
pub use types::*;
/// 宿主日志与模型审计共享的秘密登记表，用于持久化前的凭据脱敏。
pub type SecretRegistry = neutral::SecretRegistry;
/// 外围兼容审计接口身份，调用在原 caller 上下文内转交模型权威。
pub const INTERFACE: &str = "network.audit/v1";

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(from = "neutral::Settings", into = "neutral::Settings")]
/// 网络审计兼容配置，Schema 与默认值由模型领域统一维护。
pub struct Settings {
    /// 显式、限用途的内容采集策略，默认关闭。
    pub capture: CaptureSettings,
    /// 开始记录失败时继续并标缺口，或以 required 阻止发送。
    pub mode: Mode,
    /// 保留元数据记录数量上限，范围为 1..=4096。
    pub max_records: u32,
    /// 终态记录保留毫秒数，范围为 1..=604800000。
    pub retention_ms: u64,
}
impl schemars::JsonSchema for Settings {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        <neutral::Settings as schemars::JsonSchema>::schema_name()
    }
    fn json_schema(
        generator: &mut schemars::SchemaGenerator,
    ) -> schemars::Schema {
        <neutral::Settings as schemars::JsonSchema>::json_schema(generator)
    }
}
impl From<Settings> for neutral::Settings {
    fn from(value: Settings) -> Self {
        Self {
            capture: value.capture.into(),
            mode: project(value.mode).expect("固定审计模式投影"),
            max_records: value.max_records,
            retention_ms: value.retention_ms,
        }
    }
}
impl From<neutral::Settings> for Settings {
    fn from(value: neutral::Settings) -> Self {
        Self {
            capture: value.capture.into(),
            mode: project(value.mode).expect("固定审计模式投影"),
            max_records: value.max_records,
            retention_ms: value.retention_ms,
        }
    }
}
impl Default for Settings {
    fn default() -> Self {
        project(neutral::Settings::default()).expect("固定审计配置投影")
    }
}
impl Settings {
    /// 委托模型领域校验采集用途、内容容量、记录数及保留时长。
    pub fn validate(&self) -> Result<()> {
        let settings: neutral::Settings =
            project(self.clone()).map_err(bridge)?;
        settings.validate().map_err(Into::into)
    }
}

pub(crate) fn project<T: serde::Serialize, U: serde::de::DeserializeOwned>(
    value: T,
) -> composition_compat::Result<U> {
    let value = serde_json::to_value(value).map_err(|_| {
        composition_compat::Error::ValueType("audit projection")
    })?;
    serde_json::from_value(value)
        .map_err(|_| composition_compat::Error::ValueType("audit projection"))
}
fn bridge(error: composition_compat::Error) -> Error {
    Error::Protocol(format!("审计受管桥：{error}"))
}
fn old_link(
    value: magumu_model::AuditLink,
) -> composition_compat::Result<Correlation> {
    let subject = value
        .subject
        .map(|value| {
            let id = value.id.parse().map_err(|_| {
                composition_compat::Error::ValueType("audit subject id")
            })?;
            Ok(match value.tag.as_str() {
                "ConversationTurn" => {
                    crate::ExecutionSubject::ConversationTurn(id)
                }
                "Task" => crate::ExecutionSubject::Task(id),
                "Subagent" => crate::ExecutionSubject::Subagent(id),
                _ => {
                    return Err(composition_compat::Error::ValueType(
                        "audit subject tag",
                    ));
                }
            })
        })
        .transpose()?;
    Ok(Correlation {
        subject,
        project: value.project,
        agent: value.agent,
        task: value.task,
        run: value.run,
        session: value.session,
        request: value.request,
        attempt: value.attempt,
    })
}
fn old_record(value: neutral::Record) -> composition_compat::Result<Record> {
    let correlation = old_link(value.start.correlation.clone())?;
    let mut json = serde_json::to_value(value)
        .map_err(|_| composition_compat::Error::ValueType("audit record"))?;
    json["start"]["correlation"] =
        serde_json::to_value(correlation).map_err(|_| {
            composition_compat::Error::ValueType("audit correlation")
        })?;
    serde_json::from_value(json)
        .map_err(|_| composition_compat::Error::ValueType("audit record"))
}

#[derive(composition_host::Component)]
/// 保留旧 wire 身份的受管门面，存储、脱敏及持久屏障归模型审计权威。
pub struct NetworkAudit {
    #[inject]
    inner: neutral::NetworkAuditClient,
}
#[component_interface(namespace = "network", name = "audit", version = 1)]
impl NetworkAudit {
    /// 读取显式采集模式，决定采用结构遮盖还是正文脱敏投影。
    pub async fn capture_mode(
        &self,
        caller: GuestContext,
    ) -> composition_compat::Result<CaptureMode> {
        project(self.inner.in_context(caller).capture_mode().await?)
    }
    /// 将传输凭据登记至权威脱敏表，返回固定失败分类。
    pub async fn register_secret(
        &self,
        caller: GuestContext,
        secret: String,
    ) -> composition_compat::Result<std::result::Result<(), Failure>> {
        project(
            self.inner
                .in_context(caller)
                .register_secret(secret)
                .await?,
        )
    }
    /// 转交完整 SSE 帧，待协议重组和脱敏成功后保存安全正文投影。
    pub async fn capture_stream(
        &self,
        caller: GuestContext,
        id: u64,
        frames: Vec<Vec<u8>>,
    ) -> composition_compat::Result<std::result::Result<(), Failure>> {
        project(
            self.inner
                .in_context(caller)
                .capture_stream(id, frames)
                .await?,
        )
    }
    /// 查询保留中的记录并还原业务关联，过期或淘汰由内层 Failure 表示。
    pub async fn record(
        &self,
        caller: GuestContext,
        id: u64,
    ) -> composition_compat::Result<std::result::Result<Record, Failure>> {
        match self.inner.in_context(caller).record(id).await? {
            Ok(record) => Ok(Ok(old_record(record)?)),
            Err(error) => Ok(Err(project(error)?)),
        }
    }
    /// 查询指定用途是否获准采集，供传输边缘决定是否构造投影。
    pub async fn captures(
        &self,
        caller: GuestContext,
        purpose: Purpose,
    ) -> composition_compat::Result<bool> {
        self.inner
            .in_context(caller)
            .captures(project(purpose)?)
            .await
    }
    /// 转交有界完整 JSON，由权威过滤敏感内容，坏帧标记采集缺口。
    pub async fn capture(
        &self,
        caller: GuestContext,
        id: u64,
        direction: Direction,
        bytes: Vec<u8>,
    ) -> composition_compat::Result<std::result::Result<(), Failure>> {
        project(
            self.inner
                .in_context(caller)
                .capture(id, project(direction)?, bytes)
                .await?,
        )
    }
    /// 为指定记录标记解析、容量或持久化造成的内容缺口。
    pub async fn content_gap(
        &self,
        caller: GuestContext,
        id: u64,
    ) -> composition_compat::Result<std::result::Result<(), Failure>> {
        project(self.inner.in_context(caller).content_gap(id).await?)
    }
    /// 分页读取安全内容投影，同时返回续页游标和完整性缺口。
    pub async fn body(
        &self,
        caller: GuestContext,
        id: u64,
        index: u32,
    ) -> composition_compat::Result<std::result::Result<BodyPage, Failure>>
    {
        match self.inner.in_context(caller).body(id, index).await? {
            Ok(page) => Ok(Ok(BodyPage {
                part: page.part.map(project).transpose()?,
                next: page.next,
                gap: page.gap,
            })),
            Err(error) => Ok(Err(project(error)?)),
        }
    }
    /// 等待开始记录确认，并把业务关联转换为中立审计身份。
    ///
    /// required 模式须在确认成功后准入发送。底层清理回执归原 caller
    /// 作用域，显式 finish 缺席时由权威收尾为 Interrupted。
    pub async fn begin(
        &self,
        caller: GuestContext,
        start: Start,
    ) -> composition_compat::Result<
        TypedEffect<std::result::Result<u64, Failure>>,
    > {
        let start = neutral::Start {
            purpose: project(start.purpose)?,
            route: start.route,
            correlation: crate::model_bridge::dto::audit(start.correlation),
            sent_bytes: start.sent_bytes,
        };
        Ok(TypedEffect::read(project(
            self.inner.in_context(caller).begin(start).await?,
        )?))
    }
    /// 等待终态与传输计数保存，required 确认失败属于发送后审计失败。
    pub async fn finish(
        &self,
        caller: GuestContext,
        id: u64,
        outcome: Outcome,
        progress: Progress,
    ) -> composition_compat::Result<std::result::Result<(), Failure>> {
        project(
            self.inner
                .in_context(caller)
                .finish(id, project(outcome)?, project(progress)?)
                .await?,
        )
    }
    /// 按游标查询元数据并转换业务身份，limit 范围为 1..=100。
    pub async fn page(
        &self,
        caller: GuestContext,
        after: u64,
        limit: u32,
    ) -> composition_compat::Result<std::result::Result<Page, Failure>> {
        match self.inner.in_context(caller).page(after, limit).await? {
            Ok(page) => {
                let records =
                    page.records
                        .iter()
                        .cloned()
                        .map(old_record)
                        .collect::<composition_compat::Result<Vec<_>>>()?;
                let mut json = serde_json::to_value(page).map_err(|_| {
                    composition_compat::Error::ValueType("audit page")
                })?;
                json["records"] =
                    serde_json::to_value(records).map_err(|_| {
                        composition_compat::Error::ValueType(
                            "audit page records",
                        )
                    })?;
                Ok(Ok(serde_json::from_value(json).map_err(|_| {
                    composition_compat::Error::ValueType("audit page")
                })?))
            }
            Err(error) => Ok(Err(project(error)?)),
        }
    }
    /// 读取权威当前的 best_effort 或 required 审计准入策略。
    pub async fn mode(
        &self,
        caller: GuestContext,
    ) -> composition_compat::Result<Mode> {
        project(self.inner.in_context(caller).mode().await?)
    }
    /// 为逻辑请求及 attempt 保存重试决定，实际重试仍由 Provider 驱动。
    pub async fn retry(
        &self,
        caller: GuestContext,
        request: u64,
        attempt: u32,
        decision: RetryDecision,
    ) -> composition_compat::Result<std::result::Result<(), Failure>> {
        project(
            self.inner
                .in_context(caller)
                .retry(request, attempt, project(decision)?)
                .await?,
        )
    }
}
/// 使用初始空秘密表安装权威与兼容门面；root 省略时采用内存存储。
pub async fn install(
    application: &Application,
    settings: Settings,
    root: Option<std::path::PathBuf>,
) -> Result<()> {
    install_with_secrets(
        application,
        settings,
        root,
        std::sync::Arc::new(std::sync::RwLock::new(vec![])),
    )
    .await
}
/// 校验设置并安装权威与门面，内容采集复用宿主提供的秘密表。
/// root 指定持久化根，全部组件归同一 Application 所有权树。
pub async fn install_with_secrets(
    application: &Application,
    settings: Settings,
    root: Option<std::path::PathBuf>,
    secrets: SecretRegistry,
) -> Result<()> {
    settings.validate()?;
    neutral::install_with_secrets(
        application,
        project(settings).map_err(bridge)?,
        root,
        secrets,
    )
    .await?;
    application
        .install::<NetworkAudit>(NetworkAuditInputs {})
        .await
        .map_err(bridge)?;
    Ok(())
}
/// 兼容接口缺席时安装默认审计，保留宿主已有的策略和存储。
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
#[cfg(test)]
mod tests;
