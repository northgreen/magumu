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
pub type SecretRegistry = neutral::SecretRegistry;
pub const INTERFACE: &str = "network.audit/v1";

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(from = "neutral::Settings", into = "neutral::Settings")]
pub struct Settings {
    pub capture: CaptureSettings,
    pub mode: Mode,
    pub max_records: u32,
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
pub struct NetworkAudit {
    #[inject]
    inner: neutral::NetworkAuditClient,
}
#[component_interface(namespace = "network", name = "audit", version = 1)]
impl NetworkAudit {
    pub async fn capture_mode(
        &self,
        caller: GuestContext,
    ) -> composition_compat::Result<CaptureMode> {
        project(self.inner.in_context(caller).capture_mode().await?)
    }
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
    pub async fn content_gap(
        &self,
        caller: GuestContext,
        id: u64,
    ) -> composition_compat::Result<std::result::Result<(), Failure>> {
        project(self.inner.in_context(caller).content_gap(id).await?)
    }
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
    pub async fn mode(
        &self,
        caller: GuestContext,
    ) -> composition_compat::Result<Mode> {
        project(self.inner.in_context(caller).mode().await?)
    }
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
