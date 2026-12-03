//! 严格LSP启动声明；默认空服务器表。
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    /// 每个工作区和语言对应唯一服务器。
    #[serde(default)]
    pub servers: Vec<Server>,
}
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Server {
    pub name: String,
    pub workspace: PathBuf,
    pub language: String,
    pub program: String,
    #[serde(default)]
    pub args: Vec<String>,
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
