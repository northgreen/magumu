//! 任务预算与完成事实的稳定数据。
use crate::Id;
use composition_compat::{ComponentValue, PortableValue};
use serde::{Deserialize, Serialize};

/// 用户选择的任务硬预算；创建边缘将请求次数缺省冻结为 max_steps。
#[derive(
    Clone,
    Debug,
    Default,
    PartialEq,
    Serialize,
    Deserialize,
    schemars::JsonSchema,
    ComponentValue,
    PortableValue,
)]
#[serde(default, deny_unknown_fields)]
#[component_value(name = "agent.task_budget", version = 1)]
pub struct TaskBudget {
    /// 实际模型请求次数，包含重试、故障转移与上下文生成。
    #[schemars(range(min = 1))]
    pub max_model_requests: Option<u64>,
    /// 累计输入 token 准入上限。
    #[schemars(range(min = 1))]
    pub max_input_tokens: Option<u64>,
    /// 累计输出 token 预留上限。
    #[schemars(range(min = 1))]
    pub max_output_tokens: Option<u64>,
    /// 模型提交的工具调用次数，包含完成调用和失败调用。
    #[schemars(range(min = 1))]
    pub max_tool_calls: Option<u64>,
}
/// 已落盘的保守费用预留；失败、取消及未知供应商用量保留原预留。
#[derive(
    Clone, Debug, Default, Serialize, Deserialize, ComponentValue, PortableValue,
)]
#[component_value(name = "agent.task_usage", version = 1)]
pub struct TaskUsage {
    /// 所有已准入的真实生成尝试。
    pub model_requests: u64,
    /// 已预留的完整输入 token。
    pub input_tokens: u64,
    /// 已预留的输出 token。
    pub output_tokens: u64,
    /// 已准入的模型工具调用。
    pub tool_calls: u64,
}

/// 明确耗尽的任务预算维度。
#[derive(
    Clone,
    Copy,
    Debug,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    ComponentValue,
    PortableValue,
)]
#[component_value(name = "agent.task_budget_dimension", version = 1)]
pub enum TaskBudgetDimension {
    /// 模型请求次数。
    ModelRequests,
    /// 输入 token。
    InputTokens,
    /// 输出 token。
    OutputTokens,
    /// 工具调用次数。
    ToolCalls,
}
/// 完成工具的拒绝原因；参数无法改变目标身份。
#[derive(
    Clone,
    Copy,
    Debug,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    ComponentValue,
    PortableValue,
)]
#[component_value(name = "agent.task_completion_rejection", version = 1)]
pub enum TaskCompletionRejection {
    /// 当前主体属于普通会话或内部子域。
    NotExplicitTask,
    /// 主体、当前 Run 或 lease 已过期。
    Stale,
    /// 当前租约已接受过完成。
    AlreadyCompleted,
    /// 已取消或请求停止。
    Cancelled,
    /// 同一模型批次还包含其他调用。
    MixedBatch,
}
/// 已通过检查点确认的任务执行完成事实；人工验收仍独立执行。
#[derive(
    Clone, Debug, Serialize, Deserialize, ComponentValue, PortableValue,
)]
#[component_value(name = "agent.task_completion", version = 1)]
pub struct TaskCompletion {
    /// 实际提交者。
    pub agent: Id,
    /// 精确 Run。
    pub run: Id,
    /// 完成所绑定的执行租约。
    pub lease: u64,
    /// 模型提交的结果说明，作为数据保存。
    pub summary: String,
}
