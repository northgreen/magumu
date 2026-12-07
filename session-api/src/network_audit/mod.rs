//! 旧审计wire兼容门面；持久化、脱敏、容量和采集归独立模型领域。
mod client;
mod content;
mod types;
use crate::{Application, Error, Result};
pub use client::next_request;
pub use client::{Client, Meter, correlate, correlation, observe};
use composition_compat::{GuestContext, TypedEffect, component_interface};
pub use content::{
    BodyPage, BodyPart, CaptureMode, CaptureSettings, Direction,
};
use futures_util::future::LocalBoxFuture;
use magumu_model::network_audit as neutral;
use std::rc::Rc;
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
            mode: value.mode.into(),
            max_records: value.max_records,
            retention_ms: value.retention_ms,
        }
    }
}
impl From<neutral::Settings> for Settings {
    fn from(value: neutral::Settings) -> Self {
        Self {
            capture: value.capture.into(),
            mode: value.mode.into(),
            max_records: value.max_records,
            retention_ms: value.retention_ms,
        }
    }
}
impl Default for Settings {
    fn default() -> Self {
        neutral::Settings::default().into()
    }
}
impl Settings {
    /// 委托模型领域校验采集用途、内容容量、记录数及保留时长。
    pub fn validate(&self) -> Result<()> {
        let settings: neutral::Settings = self.clone().into();
        settings.validate().map_err(Into::into)
    }
}

pub(crate) trait Project<T> {
    fn project(self) -> T;
}
impl<T, U: From<T>> Project<Vec<U>> for Vec<T> {
    fn project(self) -> Vec<U> {
        self.into_iter().map(Into::into).collect()
    }
}
pub(crate) fn project<T: Project<U>, U>(
    value: T,
) -> composition_compat::Result<U> {
    Ok(value.project())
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

/// 宿主提供的NetworkAudit真实操作。
pub trait NetworkAuditBackend {
    /// 委托受管操作 capture_mode。
    fn capture_mode(
        &self,
        caller: GuestContext,
    ) -> LocalBoxFuture<'_, composition_compat::Result<CaptureMode>>;
    /// 委托受管操作 register_secret。
    fn register_secret(
        &self,
        caller: GuestContext,
        secret: String,
    ) -> LocalBoxFuture<
        '_,
        composition_compat::Result<std::result::Result<(), Failure>>,
    >;
    /// 委托受管操作 capture_stream。
    fn capture_stream(
        &self,
        caller: GuestContext,
        id: u64,
        frames: Vec<Vec<u8>>,
    ) -> LocalBoxFuture<
        '_,
        composition_compat::Result<std::result::Result<(), Failure>>,
    >;
    /// 委托受管操作 record。
    fn record(
        &self,
        caller: GuestContext,
        id: u64,
    ) -> LocalBoxFuture<
        '_,
        composition_compat::Result<std::result::Result<Record, Failure>>,
    >;
    /// 委托受管操作 captures。
    fn captures(
        &self,
        caller: GuestContext,
        purpose: Purpose,
    ) -> LocalBoxFuture<'_, composition_compat::Result<bool>>;
    /// 委托受管操作 capture。
    fn capture(
        &self,
        caller: GuestContext,
        id: u64,
        direction: Direction,
        bytes: Vec<u8>,
    ) -> LocalBoxFuture<
        '_,
        composition_compat::Result<std::result::Result<(), Failure>>,
    >;
    /// 委托受管操作 content_gap。
    fn content_gap(
        &self,
        caller: GuestContext,
        id: u64,
    ) -> LocalBoxFuture<
        '_,
        composition_compat::Result<std::result::Result<(), Failure>>,
    >;
    /// 委托受管操作 body。
    fn body(
        &self,
        caller: GuestContext,
        id: u64,
        index: u32,
    ) -> LocalBoxFuture<
        '_,
        composition_compat::Result<std::result::Result<BodyPage, Failure>>,
    >;
    /// 委托受管操作 begin。
    fn begin(
        &self,
        caller: GuestContext,
        start: Start,
    ) -> LocalBoxFuture<
        '_,
        composition_compat::Result<
            TypedEffect<std::result::Result<u64, Failure>>,
        >,
    >;
    /// 委托受管操作 finish。
    fn finish(
        &self,
        caller: GuestContext,
        id: u64,
        outcome: Outcome,
        progress: Progress,
    ) -> LocalBoxFuture<
        '_,
        composition_compat::Result<std::result::Result<(), Failure>>,
    >;
    /// 委托受管操作 page。
    fn page(
        &self,
        caller: GuestContext,
        after: u64,
        limit: u32,
    ) -> LocalBoxFuture<
        '_,
        composition_compat::Result<std::result::Result<Page, Failure>>,
    >;
    /// 委托受管操作 mode。
    fn mode(
        &self,
        caller: GuestContext,
    ) -> LocalBoxFuture<'_, composition_compat::Result<Mode>>;
    /// 委托受管操作 retry。
    fn retry(
        &self,
        caller: GuestContext,
        request: u64,
        attempt: u32,
        decision: RetryDecision,
    ) -> LocalBoxFuture<
        '_,
        composition_compat::Result<std::result::Result<(), Failure>>,
    >;
}
/// 只持有后端委托的NetworkAudit公开合同。
pub struct NetworkAudit {
    backend: Rc<dyn NetworkAuditBackend>,
}
impl NetworkAudit {
    /// 绑定真实宿主后端。
    pub fn new(backend: Rc<dyn NetworkAuditBackend>) -> Self {
        Self { backend }
    }
}
#[component_interface(namespace = "network", name = "audit", version = 1)]
impl NetworkAudit {
    /// 经真实后端执行 capture_mode。
    pub async fn capture_mode(
        &self,
        caller: GuestContext,
    ) -> composition_compat::Result<CaptureMode> {
        self.backend.capture_mode(caller).await
    }
    /// 经真实后端执行 register_secret。
    pub async fn register_secret(
        &self,
        caller: GuestContext,
        secret: String,
    ) -> composition_compat::Result<std::result::Result<(), Failure>> {
        self.backend.register_secret(caller, secret).await
    }
    /// 经真实后端执行 capture_stream。
    pub async fn capture_stream(
        &self,
        caller: GuestContext,
        id: u64,
        frames: Vec<Vec<u8>>,
    ) -> composition_compat::Result<std::result::Result<(), Failure>> {
        self.backend.capture_stream(caller, id, frames).await
    }
    /// 经真实后端执行 record。
    pub async fn record(
        &self,
        caller: GuestContext,
        id: u64,
    ) -> composition_compat::Result<std::result::Result<Record, Failure>> {
        self.backend.record(caller, id).await
    }
    /// 经真实后端执行 captures。
    pub async fn captures(
        &self,
        caller: GuestContext,
        purpose: Purpose,
    ) -> composition_compat::Result<bool> {
        self.backend.captures(caller, purpose).await
    }
    /// 经真实后端执行 capture。
    pub async fn capture(
        &self,
        caller: GuestContext,
        id: u64,
        direction: Direction,
        bytes: Vec<u8>,
    ) -> composition_compat::Result<std::result::Result<(), Failure>> {
        self.backend.capture(caller, id, direction, bytes).await
    }
    /// 经真实后端执行 content_gap。
    pub async fn content_gap(
        &self,
        caller: GuestContext,
        id: u64,
    ) -> composition_compat::Result<std::result::Result<(), Failure>> {
        self.backend.content_gap(caller, id).await
    }
    /// 经真实后端执行 body。
    pub async fn body(
        &self,
        caller: GuestContext,
        id: u64,
        index: u32,
    ) -> composition_compat::Result<std::result::Result<BodyPage, Failure>>
    {
        self.backend.body(caller, id, index).await
    }
    /// 经真实后端执行 begin。
    pub async fn begin(
        &self,
        caller: GuestContext,
        start: Start,
    ) -> composition_compat::Result<
        TypedEffect<std::result::Result<u64, Failure>>,
    > {
        self.backend.begin(caller, start).await
    }
    /// 经真实后端执行 finish。
    pub async fn finish(
        &self,
        caller: GuestContext,
        id: u64,
        outcome: Outcome,
        progress: Progress,
    ) -> composition_compat::Result<std::result::Result<(), Failure>> {
        self.backend.finish(caller, id, outcome, progress).await
    }
    /// 经真实后端执行 page。
    pub async fn page(
        &self,
        caller: GuestContext,
        after: u64,
        limit: u32,
    ) -> composition_compat::Result<std::result::Result<Page, Failure>> {
        self.backend.page(caller, after, limit).await
    }
    /// 经真实后端执行 mode。
    pub async fn mode(
        &self,
        caller: GuestContext,
    ) -> composition_compat::Result<Mode> {
        self.backend.mode(caller).await
    }
    /// 经真实后端执行 retry。
    pub async fn retry(
        &self,
        caller: GuestContext,
        request: u64,
        attempt: u32,
        decision: RetryDecision,
    ) -> composition_compat::Result<std::result::Result<(), Failure>> {
        self.backend.retry(caller, request, attempt, decision).await
    }
}

fn link(value: Correlation) -> magumu_model::AuditLink {
    let subject = value.subject.map(|subject| {
        let (tag, id) = match subject {
            crate::ExecutionSubject::ConversationTurn(id) => {
                ("ConversationTurn", id)
            }
            crate::ExecutionSubject::Task(id) => ("Task", id),
            crate::ExecutionSubject::Subagent(id) => ("Subagent", id),
        };
        magumu_model::TaggedId {
            tag: tag.into(),
            id: id.to_string(),
        }
    });
    magumu_model::AuditLink {
        subject,
        project: value.project,
        agent: value.agent,
        task: value.task,
        run: value.run,
        session: value.session,
        request: value.request,
        attempt: value.attempt,
    }
}
