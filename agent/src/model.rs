//! 中立请求、绝对用量快照及严格模型终态。
use crate::content::{Call, ContentBlock, Message};
use crate::execution::{CallFailure, CallResult, FailureKind};
use composition_compat::{ComponentValue, Data, PortableValue};

#[derive(Clone, Debug, PartialEq, ComponentValue, PortableValue)]
#[component_value(name = "agent.kernel.tool_definition", version = 1)]
/// 本轮向模型公开的工具名称、用途与输入结构。
pub struct ToolDefinition {
    /// 调用时使用的名称，须与本轮工具绑定精确对应。
    pub name: String,
    /// 帮助模型选择工具并理解参数用途的说明。
    pub description: String,
    /// 工具参数的结构化 Schema，由对应提供者解释和校验。
    pub input_schema: Data,
}
#[derive(Clone, Debug, PartialEq, ComponentValue, PortableValue)]
#[component_value(name = "agent.kernel.thinking", version = 1)]
/// 模型推理策略；具体可用选项由所选模型提供者约束。
pub enum Thinking {
    /// 关闭可配置的推理模式。
    Off,
    /// 让模型提供者自适应分配推理资源。
    Adaptive,
    /// 显式推理预算，单位为 token。
    Budget(u64),
    /// 提供者支持的推理强度标签。
    Level(String),
}
#[derive(Clone, Debug, PartialEq, ComponentValue, PortableValue)]
#[component_value(name = "agent.kernel.request", version = 1)]
/// 一次中立模型生成请求，连同本轮可见工具和生成选项。
pub struct Request {
    /// 调用者分配的请求标识，用于关联单次生成。
    pub id: String,
    /// 按上下文顺序提供给模型的消息。
    pub messages: Vec<Message>,
    /// 本轮允许模型选择的工具定义，须与实际绑定逐项一致。
    pub tools: Vec<ToolDefinition>,
    /// 本次生成采用的推理策略。
    pub thinking: Thinking,
    /// 输出 token 上限；为空时采用提供者的默认限制。
    pub output_limit: Option<u64>,
    /// 提供给模型适配器的可选缓存关联键。
    pub cache_key: Option<String>,
}
#[derive(Clone, Debug, Default, PartialEq, ComponentValue, PortableValue)]
#[component_value(name = "agent.kernel.usage", version = 1)]
/// 单次生成的累计 token 绝对快照，后到事件整体替换前值。
pub struct Usage {
    /// 输入 token 总量，包含已报告的缓存读取和写入分项。
    pub input: u64,
    /// 输出 token 总量，包含已报告的推理分项。
    pub output: u64,
    /// 从缓存读取的输入 token 数。
    /// None 表示未知，Some(0) 表示供应商明确报告零。
    pub cache_read: Option<u64>,
    /// 写入缓存的输入 token 数；为空表示未知。
    pub cache_write: Option<u64>,
    /// 推理消耗的输出 token 数；为空表示未知。
    pub reasoning: Option<u64>,
}
impl Usage {
    /// 分项属于总量；后到事件整体替换此前快照。
    pub fn validate(&self) -> CallResult<()> {
        if self.reasoning.is_some_and(|value| value > self.output)
            || self
                .cache_read
                .unwrap_or(0)
                .checked_add(self.cache_write.unwrap_or(0))
                .is_none_or(|value| value > self.input)
        {
            return Err(CallFailure::kernel(
                FailureKind::Protocol,
                "invalid_usage",
                "用量分项超过总量或发生溢出",
            ));
        }
        Ok(())
    }
}
#[derive(Clone, Debug, PartialEq, ComponentValue, PortableValue)]
#[component_value(name = "agent.kernel.finish", version = 1)]
/// 模型流的明确终态；原始原因仅用于补充诊断。
pub struct Finish {
    /// 内核用于判断正常结束、工具准入或失败的中立原因。
    pub reason: StopReason,
    /// 供应商原因最多保留 128 个 Unicode 标量。
    pub raw_reason: Option<String>,
}
#[derive(Clone, Copy, Debug, PartialEq, ComponentValue, PortableValue)]
#[component_value(name = "agent.kernel.stop_reason", version = 1)]
/// 供应商结束原因的中立分类；仅正常结束与工具调用可继续正常流程。
pub enum StopReason {
    /// 正常结束，消息应当没有工具调用。
    Stop,
    /// 模型请求工具执行，消息应当包含工具调用。
    ToolUse,
    /// 达到生成长度限制，按模型失败处理。
    Length,
    /// 生成被内容过滤策略中止。
    ContentFilter,
    /// 模型提供者报告生成错误。
    Error,
    /// 生成已中止，映射为取消失败。
    Aborted,
}
impl Finish {
    /// 从中立原因创建终态，初始时省略供应商原始原因。
    pub fn new(reason: StopReason) -> Self {
        Self {
            reason,
            raw_reason: None,
        }
    }
    /// 创建无工具调用时使用的正常结束终态。
    pub fn stop() -> Self {
        Self::new(StopReason::Stop)
    }
    /// 创建含工具调用的消息所需的工具使用终态。
    pub fn tool_use() -> Self {
        Self::new(StopReason::ToolUse)
    }
    pub(crate) fn bounded(mut self) -> Self {
        self.raw_reason = self
            .raw_reason
            .map(|reason| reason.chars().take(128).collect());
        self
    }
    pub(crate) fn failure(&self) -> Option<CallFailure> {
        let (kind, code) = match self.reason {
            StopReason::Stop | StopReason::ToolUse => return None,
            StopReason::Length => (FailureKind::Provider, "model_length"),
            StopReason::ContentFilter => {
                (FailureKind::Provider, "model_content_filter")
            }
            StopReason::Error => (FailureKind::Provider, "model_error"),
            StopReason::Aborted => (FailureKind::Cancelled, "model_aborted"),
        };
        Some(CallFailure::kernel(kind, code, "模型以异常终态结束"))
    }
}
#[derive(Clone, PartialEq, ComponentValue, PortableValue)]
#[component_value(name = "agent.kernel.replay", version = 1)]
/// 供匹配适配器续写的供应商信封；Debug 输出隐藏实际载荷。
pub struct Replay {
    /// 标识载荷解释规则的提供者领域。
    pub domain: String,
    /// 由该领域解释的续写数据，内核按原值保存。
    pub value: Data,
}
impl std::fmt::Debug for Replay {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Replay")
            .field("domain", &self.domain)
            .field("value", &"<redacted>")
            .finish()
    }
}
#[derive(Clone, Debug, PartialEq, ComponentValue, PortableValue)]
#[component_value(name = "agent.kernel.model_event", version = 1)]
/// 提供者按顺序发送给观察器的生成事件，流须以唯一终态结束。
pub enum ModelEvent {
    /// 追加到消息正文的文本增量，并转发为展示事件。
    Delta(String),
    /// 按到达顺序追加的完整内容块。
    Content(ContentBlock),
    /// 一个完整工具调用；身份须满足执行内唯一性约束。
    Call(Call),
    /// 替换此前值的累计 token 用量快照。
    Usage(Usage),
    /// 本次生成唯一的供应商续写信封。
    Replay(Replay),
    /// 本次生成唯一的结束事件；其后继续发送事件会触发协议失败。
    Finish(Finish),
}
