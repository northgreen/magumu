//! 信任边缘把服务器JSON转换为类型化声明；组件内部不传原始JSON。
use crate::{
    Connection, HttpSettings, Lifecycle, ServerSettings, StdioSettings,
};
use composition_compat::{ComponentValue, PortableValue};
use std::collections::BTreeMap;

/// 可信用户提交的服务器声明，只携带环境变量引用。
#[derive(Clone, Debug, ComponentValue, PortableValue)]
#[component_value(name = "mcp.server_declaration", version = 1)]
pub struct Declaration {
    /// 明确选择OAuth时的公开客户端身份及scope。
    pub oauth: Option<crate::oauth::Settings>,
    /// 是否允许在持久静态配置启动时自动连接。
    pub enabled: bool,
    /// 原始传输选择，与协议生命周期相互独立。
    pub connection: Transport,
}
/// 类型化传输设置；JSON路径本来就是UTF-8，转换拒绝其他路径表示。
#[derive(Clone, Debug, ComponentValue, PortableValue)]
#[component_value(name = "mcp.transport_declaration", version = 1)]
pub enum Transport {
    /// 直接程序和argv，没有shell求值。
    Stdio {
        /// 可执行名称或路径。
        command: String,
        /// 原样传入的参数。
        args: Vec<String>,
        /// 用户明确批准的工作目录。
        directory: String,
        /// 目标环境变量到源环境变量名的映射。
        environment: BTreeMap<String, String>,
        /// 独立选择的协议生命周期。
        lifecycle: Lifecycle,
        /// 初始握手毫秒上限。
        startup_ms: u64,
    },
    /// 官方Streamable HTTP传输。
    StreamableHttp {
        /// 只有连接元数据与凭据引用。
        settings: HttpSettings,
    },
}
impl TryFrom<ServerSettings> for Declaration {
    type Error = magumu_orchestration::Error;
    fn try_from(settings: ServerSettings) -> Result<Self, Self::Error> {
        let connection = match settings.connection {
            Connection::Stdio(settings) => Transport::Stdio {
                command: settings
                    .command
                    .to_str()
                    .ok_or_else(path_error)?
                    .into(),
                directory: settings
                    .directory
                    .to_str()
                    .ok_or_else(path_error)?
                    .into(),
                args: settings.args,
                environment: settings.environment,
                lifecycle: settings.lifecycle,
                startup_ms: settings.startup_ms,
            },
            Connection::StreamableHttp(settings) => {
                Transport::StreamableHttp { settings }
            }
        };
        Ok(Self {
            oauth: settings.oauth,
            enabled: settings.enabled,
            connection,
        })
    }
}
impl From<Declaration> for ServerSettings {
    fn from(declaration: Declaration) -> Self {
        let connection = match declaration.connection {
            Transport::Stdio {
                command,
                args,
                directory,
                environment,
                lifecycle,
                startup_ms,
            } => Connection::Stdio(StdioSettings {
                command: command.into(),
                directory: directory.into(),
                args,
                environment,
                lifecycle,
                startup_ms,
            }),
            Transport::StreamableHttp { settings } => {
                Connection::StreamableHttp(settings)
            }
        };
        Self {
            oauth: declaration.oauth,
            enabled: declaration.enabled,
            connection,
        }
    }
}
fn path_error() -> magumu_orchestration::Error {
    magumu_orchestration::Error::Configuration("MCP声明路径须为UTF-8".into())
}
