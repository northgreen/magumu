//! 配置只定义连接参数；信任批准与工具授权由装配宿主决定。
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::PathBuf};

/// MCP生命周期：旧版握手与逐请求发现协议明确区分。
#[derive(Clone, Debug, Default, Deserialize, Serialize, JsonSchema)]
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
