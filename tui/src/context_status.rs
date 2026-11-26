//! 用量显示只消费冻结ContextUsage，禁止界面重新计数或构建请求。
use next_agent::{ContextUsage, ContextUsagePart, Id, Snapshot};

/// 同一次冻结请求的显示快照；缺失时显示未知。
#[derive(Clone, Debug)]
pub struct ContextStatus {
    /// 所属agent，避免跨agent显示旧预算。
    pub agent: Id,
    /// 请求冻结时的上下文修订。
    pub revision: u64,
    /// 最近实际请求或只读候选，并说明估算口径。
    pub source: String,
    /// 输入总量，包含图片。
    pub used: u64,
    /// 模型硬窗口。
    pub capacity: u64,
    /// 扣除预留与安全余量的实际输入上限。
    pub input_budget: u64,
    /// 独立输出预留。
    pub output_reserve: u64,
    /// 互斥分量，由后端给出。
    pub parts: Vec<ContextPart>,
}
/// 每段保留名称和数字，单色终端也可读。
#[derive(Clone, Debug)]
pub struct ContextPart {
    /// 固定语义名称。
    pub name: String,
    /// 后端给出的同次计数。
    pub tokens: u64,
}
impl ContextPart {
    pub(crate) fn group(&self) -> &'static str {
        match self.name.as_str() {
            "System" => "context.system",
            "Tools" => "context.tools",
            "M0" => "context.baseline",
            "M1" => "context.increment",
            "History" => "context.history",
            "Current" => "context.current",
            "Runtime" => "context.runtime",
            "Image" => "context.image",
            _ => "ui.muted",
        }
    }
}
impl ContextStatus {
    pub(crate) fn from_usage(agent: Id, revision: u64, source: &str, usage: &ContextUsage) -> Self {
        Self {
            agent,
            revision,
            source: format!("{source} · 分项估算"),
            used: usage.input as u64,
            capacity: usage.capacity as u64,
            input_budget: usage.input_budget as u64,
            output_reserve: usage.output_reserve as u64,
            parts: usage
                .segments
                .iter()
                .map(|part| ContextPart {
                    name: match part.part {
                        ContextUsagePart::System => "System",
                        ContextUsagePart::Tools => "Tools",
                        ContextUsagePart::Baseline => "M0",
                        ContextUsagePart::Increment => "M1",
                        ContextUsagePart::History => "History",
                        ContextUsagePart::Current => "Current",
                        ContextUsagePart::Runtime => "Runtime",
                        ContextUsagePart::Image => "Image",
                    }
                    .into(),
                    tokens: part.tokens as u64,
                })
                .collect(),
        }
    }
    pub(crate) fn latest(snapshot: &Snapshot, agent: Id) -> Option<Self> {
        let model = &snapshot.agents.get(&agent)?.model;
        // 只读取最新请求的八个计数，正文Delta不会触发历史或tokenizer扫描。
        let request = snapshot
            .runs
            .values()
            .rev()
            .filter(|run| run.agent == agent)
            .flat_map(|run| run.requests.iter().rev())
            .find(|request| &request.model == model)?;
        Some(Self::from_usage(
            agent,
            request.context_revision,
            "最近实际请求",
            request.context_usage.as_ref()?,
        ))
    }
}
