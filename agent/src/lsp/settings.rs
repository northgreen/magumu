//! LSP 的严格启动声明；工作区和语言共同确定共享服务器身份。
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// 默认关闭；仅可信宿主批准后调用 install。
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    /// 空表时没有工具或进程。
    #[serde(default)]
    pub servers: Vec<Server>,
}

/// 单个工作区、语言的显式可执行声明。
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Server {
    /// 配置内唯一服务器名称。
    pub name: String,
    /// 必须为绝对工作区路径，运行时规范化并匹配调用根。
    pub workspace: PathBuf,
    /// LSP languageId，例如 rust、c、python。
    pub language: String,
    /// 显式程序，按宿主 PATH 查找；没有 shell 展开。
    pub program: String,
    /// 参数数组。
    #[serde(default)]
    pub args: Vec<String>,
    /// 握手、查询和诊断等待的毫秒上限，默认 10000。
    #[serde(default = "timeout")]
    pub timeout_ms: u64,
}
fn timeout() -> u64 {
    10_000
}
impl Settings {
    /// 纯校验；执行与信任批准由宿主负责。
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
