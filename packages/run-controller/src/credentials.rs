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
/// 兼容凭据来源声明；实际获取、成功值缓存及脱敏归模型领域。
pub enum CredentialSource {
    /// 用户显式配置的 Bearer 值，Debug 输出使用遮盖文本。
    Literal(String),
    /// 首次真实请求时执行的有界 argv 命令，须由宿主完成来源信任准入。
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
/// 受限凭据命令，输出仅接受一个 UTF-8 Bearer 值及可选末尾 CR/LF。
pub struct CredentialCommand {
    /// 首项为程序，其余为独立参数，最多 128 项，按 argv 直接执行。
    pub argv: Vec<String>,
    /// 命令及输出管道的总时限，范围为 1..=300000 毫秒，默认 10000。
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
/// 返回与模型领域来源校验一致的 Schema，支持空来源、直接值及严格命令对象。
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
/// 固定凭据失败分类，让程序输出和 argv 保持在私有边界。
pub enum CredentialFailure {
    /// 秘密或来源登记预算耗尽，旧登记继续保留以保护迟到日志。
    RegistryFull,
    /// 声明的环境变量缺失或读取失败。
    MissingEnvironment,
    /// 获取的凭据违反非空、可打印 ASCII 或 16KiB 长度约束。
    InvalidValue,
    /// 凭据命令启动失败。
    Spawn,
    /// 凭据命令以非零状态退出。
    Exit,
    /// 命令输出超过 16KiB 上限。
    OutputLimit,
    /// 命令执行或输出读取超过总时限。
    Timeout,
    /// 读取命令输出时发生 I/O 错误。
    Read,
}
#[cfg(test)]
fn failure(reason: CredentialFailure) -> Error {
    use magumu_model::credentials::CredentialFailure as ModelFailure;
    let reason = match reason {
        CredentialFailure::RegistryFull => ModelFailure::RegistryFull,
        CredentialFailure::MissingEnvironment => {
            ModelFailure::MissingEnvironment
        }
        CredentialFailure::InvalidValue => ModelFailure::InvalidValue,
        CredentialFailure::Spawn => ModelFailure::Spawn,
        CredentialFailure::Exit => ModelFailure::Exit,
        CredentialFailure::OutputLimit => ModelFailure::OutputLimit,
        CredentialFailure::Timeout => ModelFailure::Timeout,
        CredentialFailure::Read => ModelFailure::Read,
    };
    Error::Credential(reason)
}
/// 校验环境名称与直接来源的互斥关系、值格式及命令限额。
/// 此入口只检查声明，凭据获取留在真实发送路径。
pub fn validate(
    env: Option<&str>,
    source: Option<&CredentialSource>,
) -> Result<()> {
    let source = source.cloned().map(Into::into);
    neutral::validate(env, source.as_ref()).map_err(Into::into)
}
/// 在输出边缘遮盖已登记的秘密，复用模型领域的进程级登记表。
pub fn redact(text: &str) -> String {
    neutral::redact(text)
}
/// 校验来源并登记显式直接值；命令声明仅接受静态检查。
/// 登记超限返回 RegistryFull，已有秘密继续受到保护。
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
