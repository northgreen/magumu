//! 严格LSP启动声明；默认空服务器表。
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// 按工作区和语言声明按需启动的语言服务器。
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    /// 每个工作区和语言对应唯一服务器。
    #[serde(default)]
    pub servers: Vec<Server>,
}
/// 单个语言服务器的身份、工作区和进程启动参数。
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Server {
    /// 配置中唯一的语言服务器名称。
    pub name: String,
    /// 服务器负责的工作区绝对路径。
    pub workspace: PathBuf,
    /// 服务器处理的语言标识符。
    pub language: String,
    /// 通过独立进程启动的语言服务器程序。
    pub program: String,
    /// 按原样传入程序的参数列表。
    #[serde(default)]
    pub args: Vec<String>,
    /// 请求超时毫秒数，范围为1至300000，默认为10000。
    #[serde(default = "timeout")]
    pub timeout_ms: u64,
}
fn timeout() -> u64 {
    10_000
}
impl Settings {
    /// 只校验配置；执行信任与权限由宿主授予。
    pub fn validate(&self) -> crate::Result<()> {
        let mut names = std::collections::BTreeSet::new();
        let mut domains = std::collections::BTreeSet::new();
        if self.servers.len() > 32 {
            return Err(crate::Error::Configuration(
                "LSP server limit: 32".into(),
            ));
        }
        for server in &self.servers {
            if server.name.trim().is_empty()
                || server.language.trim().is_empty()
                || server.program.trim().is_empty()
                || !server.workspace.is_absolute()
                || !(1..=300_000).contains(&server.timeout_ms)
                || !names.insert(&server.name)
                || !domains.insert((&server.workspace, &server.language))
                || server.program.contains('\0')
                || server.args.iter().any(|arg| arg.contains('\0'))
            {
                return Err(crate::Error::Configuration(
                    "invalid or duplicate LSP server declaration".into(),
                ));
            }
        }
        Ok(())
    }
}
