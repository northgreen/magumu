//! 实际请求目标的冻结运行数据。
use composition_compat::ComponentValue;
use serde::{Deserialize, Serialize};
/// 随实际目标冻结的数据；不参与稳定 system 前缀的正文组装。
#[derive(
    Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ComponentValue,
)]
#[component_value(name = "agent.runtime_prompt", version = 1)]
pub struct RuntimePrompt {
    /// 应用启动时冻结的 UTC 日期，格式为 YYYY-MM-DD。
    pub time: String,
    /// 宿主已规范化的工作区展示值。
    pub workspace: String,
    /// 有效 UI 或 headless 语言快照。
    pub language: String,
    /// 实际远端模型 ID；外部或本地组件自行管理时为未知。
    pub model: Option<String>,
    /// 本次连接的 Provider 名称，不参与模型模板选择。
    pub provider: String,
    /// 过滤后的真实工具名。
    pub tools: Vec<String>,
}
