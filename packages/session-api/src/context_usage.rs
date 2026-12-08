//! 冻结请求的预算分项数据。
use composition_compat::ComponentValue;
use serde::{Deserialize, Serialize};

/// 互斥的上下文组成；不以正文中的标签猜测来源或提升可信级别。
#[derive(
    Clone,
    Copy,
    Debug,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    ComponentValue,
    composition_compat::PortableValue,
)]
#[component_value(name = "agent.context_usage_part", version = 2)]
pub enum ContextUsagePart {
    /// 冻结的系统规则。
    System,
    /// 本轮工具定义。
    Tools,
    /// 物化基线。
    Baseline,
    /// 受控知识和摘要增量。
    Increment,
    /// 之前的会话正文。
    History,
    /// 当前Run的用户输入、助手中间回复、工具调用及结果。
    Current,
    /// 由投影器添加的实时任务数据。
    Runtime,
    /// 图片瓦片保守预算；和文字、工具结构分开，保持总量守恒。
    Image,
}
/// 一个部分的估算token，和其他部分互斥。
#[derive(
    Clone,
    Debug,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    ComponentValue,
    composition_compat::PortableValue,
)]
#[component_value(name = "agent.context_usage_segment", version = 1)]
pub struct ContextUsageSegment {
    /// 该部分的语义来源。
    pub part: ContextUsagePart,
    /// 从已测总量按公式权重分配，供应商事实保存在独立 usage。
    pub tokens: usize,
}
/// 冻结请求的预算视图；供应商usage仍通过独立ModelUsage保存。
#[derive(
    Clone,
    Debug,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    ComponentValue,
    composition_compat::PortableValue,
)]
#[component_value(name = "agent.context_usage", version = 1)]
pub struct ContextUsage {
    /// 本次预算采用的完整输入估算，包含工具及独立图片成本。
    pub input: usize,
    /// 模型声明的总窗口。
    pub capacity: usize,
    /// 独立输出预留，不包含在input中。
    pub output_reserve: usize,
    /// 余量和输出预留扣除后的输入上限。
    pub input_budget: usize,
    /// 分项均为结构权重估算，不能标为精确tokenizer结果。
    pub estimated_parts: bool,
    /// 含零值的固定顺序分项，合计等于input。
    pub segments: Vec<ContextUsageSegment>,
}
