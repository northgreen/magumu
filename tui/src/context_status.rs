//! 上下文管线到状态栏的显示插口；这里既不估算token，也不重新构建请求

/// 上游从同一冻结ContextUsage物化的显示快照；缺失时界面显示“上下文未知”。
#[derive(Clone, Debug)]
pub struct ContextStatus {
    /// 快照所属agent，防止切换agent后展示另一请求的预算。
    pub agent: next_agent::Id,
    /// 上游物化/请求修订，用于来源审计。
    pub revision: u64,
    /// 冻结候选或最近真实请求，以及精确/估算口径的明确文字。
    pub source: String,
    /// 同次预算的输入总量，由上游提供。
    pub used: u64,
    /// 同次预算的输入容量，由上游提供。
    pub capacity: u64,
    /// 互斥分量；不在UI重新计数或合计猜测。
    pub parts: Vec<ContextPart>,
}

/// 每段保留名称和数字，单色终端也能区分。
#[derive(Clone, Debug)]
pub struct ContextPart {
    /// 上游定义的分量名称。
    pub name: String,
    /// 上游定义的同次计数。
    pub tokens: u64,
}
