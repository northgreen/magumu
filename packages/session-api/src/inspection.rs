//! 只读上下文查询的输入和结果。
use crate::*;
use composition_compat::ComponentValue;
/// 可信用户的上下文检查请求，不作为模型工具暴露。
#[derive(Clone, Debug, ComponentValue)]
#[component_value(name = "agent.context_inspection_request", version = 1)]
pub struct ContextInspectionRequest {
    /// 需要检查的Agent。
    pub agent: Id,
    /// 可选临时user正文，只追加在副本中，不创建或修改任务。
    pub draft: Option<String>,
}
/// 不含额外历史副本的物化检查信息。
#[derive(Clone, Debug, ComponentValue)]
#[component_value(
    name = "agent.context_inspection_materialization",
    version = 1
)]
pub struct InspectionMaterialization {
    /// 如果真正提交该候选，会采用的代次。
    pub epoch: u64,
    /// 本次投影决策。
    pub reason: MaterializationReason,
}
/// 已冻结的统一模型上下文；不是HTTP封包，也不保证之后发送时状态不变。
#[derive(Clone, Debug, ComponentValue)]
#[component_value(name = "agent.context_inspection", version = 2)]
pub struct ContextInspection {
    /// 同一候选的预算分项；无法构造请求时为None，分项明确是估算值。
    pub context_usage: Option<crate::ContextUsage>,
    /// 原始目标Agent。
    pub agent: Id,
    /// 当前会话，不分配新Session。
    pub session: Id,
    /// 实际模型别名。
    pub model: String,
    /// 冻结的会话修订。
    pub revision: u64,
    /// 已存在的活动任务；None表示未来任务尚未创建。
    pub task: Option<Id>,
    /// 已存在的活动Run，不能用旧Run冒充未来Run。
    pub run: Option<Id>,
    /// 输入硬预算，不扣除供应商缓存命中量。
    pub input_budget: usize,
    /// 成功投影后的完整输入计数；无法投影时为None。
    pub tokens: Option<usize>,
    /// 实际可发送候选；需要摘要或输入错误时为None，不伪造空上下文。
    pub request: Option<ModelRequest>,
    /// 同一次投影冻结的指令清单。
    pub instructions: Option<crate::instructions::InstructionInventory>,
    /// 只读候选的代次和原因，不代表已经提交。
    pub materialization: Option<InspectionMaterialization>,
    /// 副本中模拟的回收数量，实际会话账本不变。
    pub would_apply: usize,
    /// 真实发送前是否可能先生成摘要；本检查不会执行它。
    pub would_compress: bool,
    /// 无法得到可发送候选的明确业务错误。
    pub problem: Option<Error>,
    /// 未知未来身份、未确认落盘和在途回复等边界说明。
    pub warnings: Vec<String>,
}
