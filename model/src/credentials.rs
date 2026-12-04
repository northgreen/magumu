//! 进程内凭据来源与首次发送获取；成功值仅驻留内存。
use crate::{Error, Result};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::{
    fmt,
    sync::{Arc, RwLock},
};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

/// 直接值或显式 argv 命令；环境变量沿 api_key_env 声明。
#[derive(
    Clone,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Serialize,
    Deserialize,
    JsonSchema,
    composition_compat::ComponentValue,
    composition_compat::PortableValue,
)]
#[serde(untagged)]
#[component_value(name = "model.credential_source", version = 1)]
pub enum CredentialSource {
    /// 用户在配置中显式填写的 Bearer 值。
    Literal(String),
    /// 无隐式 shell 的有界命令。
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
/// 命令输出仅接受一个 UTF-8 Bearer 值，允许末尾 CR/LF。
#[derive(
    Clone,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Serialize,
    Deserialize,
    JsonSchema,
    composition_compat::ComponentValue,
    composition_compat::PortableValue,
)]
#[serde(deny_unknown_fields)]
#[component_value(name = "model.credential_command", version = 1)]
pub struct CredentialCommand {
    /// 首项为程序路径，其余为独立参数，最多 128 项。
    #[schemars(length(min = 1, max = 128))]
    pub argv: Vec<String>,
    /// 整个命令及输出管道的时限，1..=300000 毫秒。
    #[serde(default = "command_timeout")]
    #[schemars(range(min = 1, max = 300000))]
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
fn command_timeout() -> u64 {
    10000
}

/// 与运行时来源校验保持一致的配置 Schema。
pub fn source_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    schemars::json_schema!({
        "anyOf": [
            {"type": "null", "description": "未指定直接值或命令来源。"},
            {"type": "string", "minLength": 1, "maxLength": 16384,
             "description": "用户显式填写的Bearer凭据，运行期日志统一脱敏。",
             "pattern": "^[!-~]+$"},
            {"type": "object", "additionalProperties": false,
              "description": "首次真实请求时执行的有界凭据命令。",
              "required": ["argv"], "properties": {
                "argv": {"type": "array", "minItems": 1, "maxItems": 128,
                    "description": "首项为程序，其余为独立参数；不隐式使用shell。",
                    "prefixItems": [{"type": "string", "pattern": "\\S",
                        "description": "非空白程序路径或可执行名称。",
                        "not": {"pattern": "\\u0000"}}],
                    "items": {"type": "string",
                        "description": "原样传递且不含NUL的独立参数。",
                        "not": {"pattern": "\\u0000"}}},
                "timeout_ms": {"type": "integer", "minimum": 1,
                    "description": "命令及输出读取的总时限，单位毫秒。",
                    "maximum": 300000, "default": 10000}
             }}
        ]
    })
}

/// 固定分类确保外部程序的 stdout/stderr/argv 留在私有内存。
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
#[component_value(name = "model.credential_failure", version = 1)]
pub enum CredentialFailure {
    /// 进程凭据/来源登记预算耗尽；保留旧值以保护迟到日志。
    RegistryFull,
    /// 环境变量来源未设置或为空。
    MissingEnvironment,
    /// 直接值或环境值不符合凭据格式。
    InvalidValue,
    /// 凭据命令无法启动。
    Spawn,
    /// 凭据命令以非零状态退出。
    Exit,
    /// 凭据命令输出超过 16KiB 上限。
    OutputLimit,
    /// 凭据命令超过配置时限。
    Timeout,
    /// 读取凭据命令输出时发生 I/O 错误。
    Read,
}
fn failure(reason: CredentialFailure) -> Error {
    Error::Credential(reason)
}

/// 静态校验只消费来源声明；获取发生于真实发送路径。
pub fn validate(
    env: Option<&str>,
    source: Option<&CredentialSource>,
) -> Result<()> {
    if env.is_some() && source.is_some() {
        return Err(Error::Configuration("api_key 与 api_key_env 互斥".into()));
    }
    if env.is_some_and(|name| {
        name.is_empty()
            || name.contains(['=', '\0'])
            || name.chars().any(char::is_whitespace)
    }) {
        return Err(Error::Configuration("api_key_env 名称无效".into()));
    }
    match source {
        Some(CredentialSource::Literal(value)) if !valid_value(value) => Err(
            Error::Configuration("api_key 须为有效的非空 Bearer 值".into()),
        ),
        Some(CredentialSource::Command(command))
            if command.argv.is_empty()
                || command.argv.len() > 128
                || command.argv[0].trim().is_empty()
                || command.argv.iter().any(|arg| arg.contains('\0'))
                || !(1..=300000).contains(&command.timeout_ms) =>
        {
            Err(Error::Configuration(
                "api_key 命令 argv 或 timeout_ms 无效".into(),
            ))
        }
        _ => Ok(()),
    }
}
fn valid_value(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 16384
        && value.bytes().all(|byte| (33..=126).contains(&byte))
}
/// 最终输出边缘的凭据脱敏；缓存跨请求共享且从未序列化。
pub fn redact(text: &str) -> String {
    registry::redact(text)
}

/// 保护用户显式填写的直接值；环境及命令声明保持纯检查。
/// 使用同一固定登记预算，超限时保留旧值并返回RegistryFull。
pub fn protect_source(source: Option<&CredentialSource>) -> Result<()> {
    validate(None, source)?;
    if let Some(CredentialSource::Literal(value)) = source {
        registry::register(value)?;
    }
    Ok(())
}

/// Provider连接及完整来源绑定的进程缓存；克隆共享互斥获取状态。
#[derive(Clone)]
pub struct Credentials {
    env: Option<String>,
    source: Option<CredentialSource>,
    value: Arc<Mutex<Option<Option<String>>>>,
}
impl Credentials {
    /// 按 Provider、端点与完整来源声明复用进程内获取状态。
    /// 构造仅校验声明；来源登记预算耗尽时返回 `Credential(RegistryFull)` 分类。
    pub fn shared(
        provider: &str,
        endpoint: &str,
        env: Option<String>,
        source: Option<CredentialSource>,
    ) -> Result<Self> {
        registry::shared(provider, endpoint, env, source)
    }
    /// 校验互斥来源并创建独立缓存；两个来源均为 `None` 时允许匿名请求。
    /// 环境读取及命令执行推迟到 `get()`。
    pub fn new(
        env: Option<String>,
        source: Option<CredentialSource>,
    ) -> Result<Self> {
        validate(env.as_deref(), source.as_ref())?;
        Ok(Self {
            env,
            source,
            value: Arc::new(Mutex::new(None)),
        })
    }
    /// 在真实发送前获取凭据，并缓存成功结果；匿名来源返回 `Ok(None)`。
    /// 等待缓存锁与命令执行均观察取消信号，获取失败保留固定分类且可再次获取。
    pub async fn get(
        &self,
        cancel: &CancellationToken,
    ) -> Result<Option<String>> {
        let mut cached = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(Error::Cancelled),
            guard = self.value.lock() => guard,
        };
        if let Some(value) = cached.as_ref() {
            return Ok(value.clone());
        }
        let value = match (&self.env, &self.source) {
            (Some(name), _) => {
                Some(std::env::var(name).map_err(|_| {
                    failure(CredentialFailure::MissingEnvironment)
                })?)
            }
            (_, Some(CredentialSource::Literal(value))) => Some(value.clone()),
            (_, Some(CredentialSource::Command(command))) => {
                Some(command::acquire(command, cancel).await?)
            }
            _ => None,
        };
        if let Some(value) = &value {
            if !valid_value(value) {
                return Err(failure(CredentialFailure::InvalidValue));
            }
            registry::register(value)?;
        }
        *cached = Some(value.clone());
        Ok(value)
    }
}
mod command;
pub(crate) mod http;
mod registry;

#[cfg(test)]
mod tests;
