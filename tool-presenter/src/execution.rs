//! 展示快照只保存已接受的数据与关联标识，绝无执行或授权能力。
use composition_compat::{ComponentValue, PortableValue};
use serde::{Deserialize, Serialize};

/// 已在业务边界格式化的展示错误；类型分类与用户提示分别保留。
#[derive(
    Clone,
    Debug,
    PartialEq,
    Serialize,
    Deserialize,
    ComponentValue,
    PortableValue,
)]
#[component_value(name = "ui.display_failure", version = 1)]
#[serde(deny_unknown_fields)]
pub struct DisplayFailure {
    /// 来源提供的稳定错误分类。
    pub kind: String,
    /// 与业务界面一致的错误提示。
    pub message: String,
}

/// 独立于执行领域的只读展示输入，使用独立名义身份。
#[derive(
    Clone,
    Debug,
    PartialEq,
    Serialize,
    Deserialize,
    ComponentValue,
    PortableValue,
)]
#[component_value(name = "ui.execution_view", version = 1)]
#[serde(deny_unknown_fields)]
pub struct ExecutionView {
    /// 原工具注册宿主，缺失时仅允许默认展示。
    pub tool_session: Option<String>,
    /// 原工具注册代次。
    pub tool_generation: u64,
    /// 批准来源的展示元数据，绝非授权凭据。
    pub approval: Option<serde_json::Value>,
    /// 原工具调用标识。
    pub id: String,
    /// 原运行关联标识。
    pub run: u64,
    /// 原执行者关联标识。
    pub agent: u64,
    /// 已接受的工具名称。
    pub name: String,
    /// 已接受的原参数。
    pub arguments: serde_json::Value,
    /// 仅供展示的状态标签。
    pub state: String,
    /// 已接受的原始输出，包含图片等结构化字段。
    pub output: Option<serde_json::Value>,
    /// 边界投影后的结构化展示错误。
    pub error: Option<DisplayFailure>,
    /// 已接受的最近进度。
    pub progress: String,
    /// 开始时间，Unix 毫秒。
    pub started_ms: u64,
    /// 结束时间，Unix 毫秒。
    pub finished_ms: Option<u64>,
}
