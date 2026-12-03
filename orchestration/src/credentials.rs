//! 旧凭据wire门面；来源解析、命令执行、缓存与脱敏由模型领域持有。
use crate::{Error, Result};
use magumu_model::credentials as neutral;
use serde::{Deserialize, Serialize};
use std::fmt;
use tokio_util::sync::CancellationToken;

#[derive(
    Clone,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Serialize,
    Deserialize,
    composition_compat::ComponentValue,
    composition_compat::PortableValue,
)]
#[serde(from = "neutral::CredentialSource", into = "neutral::CredentialSource")]
#[component_value(name = "agent.credential_source", version = 1)]
pub enum CredentialSource {
    Literal(String),
    Command(CredentialCommand),
}
impl fmt::Debug for CredentialSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Literal(_) => "Literal([REDACTED])",
            Self::Command(_) => "Command([REDACTED])",
        })
    }
}
#[derive(
    Clone,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Serialize,
    Deserialize,
    composition_compat::ComponentValue,
    composition_compat::PortableValue,
)]
#[serde(
    from = "neutral::CredentialCommand",
    into = "neutral::CredentialCommand"
)]
#[component_value(name = "agent.credential_command", version = 1)]
pub struct CredentialCommand {
    pub argv: Vec<String>,
    pub timeout_ms: u64,
}
impl fmt::Debug for CredentialCommand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CredentialCommand")
            .field("argv", &"[REDACTED]")
            .field("timeout_ms", &self.timeout_ms)
            .finish()
    }
}
impl From<CredentialSource> for neutral::CredentialSource {
    fn from(value: CredentialSource) -> Self {
        crate::model_bridge::settings::credential(value)
    }
}
impl From<neutral::CredentialSource> for CredentialSource {
    fn from(value: neutral::CredentialSource) -> Self {
        crate::model_bridge::settings::old_credential(value)
    }
}
impl From<CredentialCommand> for neutral::CredentialCommand {
    fn from(value: CredentialCommand) -> Self {
        Self {
            argv: value.argv,
            timeout_ms: value.timeout_ms,
        }
    }
}
impl From<neutral::CredentialCommand> for CredentialCommand {
    fn from(value: neutral::CredentialCommand) -> Self {
        Self {
            argv: value.argv,
            timeout_ms: value.timeout_ms,
        }
    }
}
macro_rules! settings_schema {
    ($old:ty, $new:ty) => {
        impl schemars::JsonSchema for $old {
            fn schema_name() -> std::borrow::Cow<'static, str> {
                <$new as schemars::JsonSchema>::schema_name()
            }
            fn json_schema(
                generator: &mut schemars::SchemaGenerator,
            ) -> schemars::Schema {
                <$new as schemars::JsonSchema>::json_schema(generator)
            }
        }
    };
}
settings_schema!(CredentialSource, neutral::CredentialSource);
settings_schema!(CredentialCommand, neutral::CredentialCommand);
pub fn source_schema(
    generator: &mut schemars::SchemaGenerator,
) -> schemars::Schema {
    neutral::source_schema(generator)
}

#[derive(
    Clone,
    Debug,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    composition_compat::ComponentValue,
    composition_compat::PortableValue,
)]
#[component_value(name = "agent.credential_failure", version = 1)]
pub enum CredentialFailure {
    RegistryFull,
    MissingEnvironment,
    InvalidValue,
    Spawn,
    Exit,
    OutputLimit,
    Timeout,
    Read,
}
#[cfg(test)]
fn failure(reason: CredentialFailure) -> Error {
    Error::Credential(reason)
}
pub fn validate(
    env: Option<&str>,
    source: Option<&CredentialSource>,
) -> Result<()> {
    let source = source.cloned().map(Into::into);
    neutral::validate(env, source.as_ref()).map_err(Into::into)
}
pub fn redact(text: &str) -> String {
    neutral::redact(text)
}
pub fn protect_source(source: Option<&CredentialSource>) -> Result<()> {
    let source = source.cloned().map(Into::into);
    neutral::protect_source(source.as_ref()).map_err(Into::into)
}

/// 旧凭据单元用例沿模型所有者执行，生产传输只通过Factory能力。
#[cfg(test)]
#[derive(Clone)]
pub(crate) struct Credentials(neutral::Credentials);
#[cfg(test)]
impl Credentials {
    pub(crate) fn new(
        env: Option<String>,
        source: Option<CredentialSource>,
    ) -> Result<Self> {
        neutral::Credentials::new(env, source.map(Into::into))
            .map(Self)
            .map_err(Into::into)
    }
    pub(crate) async fn get(
        &self,
        cancel: &CancellationToken,
    ) -> Result<Option<String>> {
        self.0.get(cancel).await.map_err(Into::into)
    }
}
#[cfg(test)]
mod cancellation_tests;
#[cfg(test)]
mod followup_tests;
pub(crate) mod http;
#[cfg(test)]
mod registry;
#[cfg(test)]
mod tests;
