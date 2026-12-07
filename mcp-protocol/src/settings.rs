//! 配置只定义连接参数；信任批准与工具授权由装配宿主决定。
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::PathBuf};

/// MCP所有者声明；空集合且服务器默认停用。
#[derive(Clone, Debug, Default, Deserialize, Serialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    /// 静态服务器身份到连接声明的映射；仅可信配置来源可自动启动。
    pub servers: BTreeMap<String, ServerSettings>,
}

/// 服务器连接与启动策略，凭据仅按环境变量名称引用。
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ServerSettings {
    /// HTTP服务器的显式OAuth设置，缺省只使用匿名或环境Bearer。
    #[serde(default)]
    pub oauth: Option<crate::oauth::Settings>,
    /// 明确开启时才在应用启动连接；缺省停用，仍可由用户命令选择。
    #[serde(default)]
    pub enabled: bool,
    /// 传输配置独立于协议生命周期；选择stdio或Streamable HTTP。
    pub connection: Connection,
}

/// 互斥的传输选择；协议生命周期仍在各连接设置中明确声明。
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(
    tag = "transport",
    content = "settings",
    rename_all = "snake_case",
    deny_unknown_fields
)]
#[schemars(transform = connection_schema)]
pub enum Connection {
    /// 直接程序与argv，无shell求值。
    Stdio(StdioSettings),
    /// 官方SDK Streamable HTTP传输。
    StreamableHttp(HttpSettings),
}
fn connection_schema(schema: &mut schemars::Schema) {
    let Some(branches) = schema
        .get_mut("oneOf")
        .and_then(|value| value.as_array_mut())
    else {
        return;
    };
    for branch in branches {
        let description = branch
            .get("description")
            .cloned()
            .unwrap_or_else(|| "明确的MCP传输参数".into());
        for name in ["transport", "settings"] {
            if let Some(field) = branch
                .get_mut("properties")
                .and_then(|properties| properties.get_mut(name))
                .and_then(|field| field.as_object_mut())
            {
                field.insert("description".into(), description.clone());
            }
        }
    }
}
impl Connection {
    /// 启动前查询缺失凭据，只返回环境变量名，不读取或记录变量值。
    pub fn missing_environment(&self) -> Vec<String> {
        let keys: Vec<_> = match self {
            Self::Stdio(settings) => settings.environment.values().collect(),
            Self::StreamableHttp(settings) => {
                settings.bearer_env.iter().collect()
            }
        };
        keys.into_iter()
            .filter(|key| std::env::var_os(key).is_none())
            .cloned()
            .collect()
    }
}

/// HTTP连接声明；URL禁止内嵌凭据，Bearer只能使用环境引用。
#[derive(
    Clone,
    Deserialize,
    Serialize,
    JsonSchema,
    composition_compat::ComponentValue,
    composition_compat::PortableValue,
)]
#[component_value(name = "mcp.http_settings", version = 1)]
#[serde(deny_unknown_fields)]
pub struct HttpSettings {
    /// 完整服务器URL；拒绝userinfo、query及fragment。
    pub endpoint: String,
    /// 显式授权本地及内网地址，默认只允许公有地址。
    #[serde(default)]
    pub allow_private: bool,
    /// Bearer凭据环境变量名；缺省为匿名请求。
    #[serde(default)]
    pub bearer_env: Option<String>,
    /// initialize或2026-07-28逐请求discover，无隐式降级。
    #[serde(default)]
    pub lifecycle: Lifecycle,
    /// 初始协商毫秒期限，默认10000，范围1..300000。
    #[serde(default = "startup_ms")]
    #[schemars(range(min = 1, max = 300000))]
    pub startup_ms: u64,
}
impl std::fmt::Debug for HttpSettings {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("HttpSettings")
            .field("allow_private", &self.allow_private)
            .field("has_credentials", &self.bearer_env.is_some())
            .field("lifecycle", &self.lifecycle)
            .field("startup_ms", &self.startup_ms)
            .finish_non_exhaustive()
    }
}

/// MCP生命周期：旧版握手与逐请求发现协议明确区分。
#[derive(
    Clone,
    Debug,
    Default,
    Deserialize,
    Serialize,
    JsonSchema,
    composition_compat::ComponentValue,
    composition_compat::PortableValue,
)]
#[component_value(name = "mcp.lifecycle", version = 1)]
#[serde(rename_all = "snake_case")]
pub enum Lifecycle {
    /// 兼容采用initialize的服务器。
    #[default]
    Initialize,
    /// 使用2026-07-28的server/discover，不隐式降级。
    Discover,
}

/// 可信宿主批准的stdio启动声明；不允许shell命令求值。
#[derive(Clone, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StdioSettings {
    /// 可执行路径或由宿主受控PATH解析的程序名称。
    pub command: PathBuf,
    /// 原样传入的argv，不进行变量或shell展开。
    #[serde(default)]
    pub args: Vec<String>,
    /// 子进程工作区；宿主必须先确认该路径的访问权限。
    pub directory: PathBuf,
    /// 显式环境变量映射：子进程变量名对应宿主变量名。
    /// 未列出的密钥不会传给外部服务器，缺失值在启动前报错。
    #[serde(default)]
    pub environment: BTreeMap<String, String>,
    /// 协商生命周期，默认initialize；discover需服务器明确支持。
    #[serde(default)]
    pub lifecycle: Lifecycle,
    /// 初始握手的毫秒期限，默认10000；零值非法。
    #[serde(default = "startup_ms")]
    pub startup_ms: u64,
}

fn startup_ms() -> u64 {
    10_000
}

impl std::fmt::Debug for StdioSettings {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("StdioSettings")
            .field("argument_count", &self.args.len())
            .field("environment_count", &self.environment.len())
            .field("lifecycle", &self.lifecycle)
            .field("startup_ms", &self.startup_ms)
            .finish_non_exhaustive()
    }
}
