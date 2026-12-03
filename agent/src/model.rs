//! 中立请求、绝对用量快照及严格模型终态。
use crate::content::{Call, ContentBlock, Message};
use crate::execution::{CallFailure, CallResult, FailureKind};
use composition_compat::{ComponentValue, Data, PortableValue};

#[derive(Clone, Debug, PartialEq, ComponentValue, PortableValue)]
#[component_value(name = "agent.kernel.tool_definition", version = 1)]
pub struct ToolDefinition {
    pub name: String,
    pub description: String,
    pub input_schema: Data,
}
#[derive(Clone, Debug, PartialEq, ComponentValue, PortableValue)]
#[component_value(name = "agent.kernel.thinking", version = 1)]
pub enum Thinking {
    Off,
    Adaptive,
    Budget(u64),
    Level(String),
}
#[derive(Clone, Debug, PartialEq, ComponentValue, PortableValue)]
#[component_value(name = "agent.kernel.request", version = 1)]
pub struct Request {
    pub id: String,
    pub messages: Vec<Message>,
    pub tools: Vec<ToolDefinition>,
    pub thinking: Thinking,
    pub output_limit: Option<u64>,
    pub cache_key: Option<String>,
}
#[derive(Clone, Debug, Default, PartialEq, ComponentValue, PortableValue)]
#[component_value(name = "agent.kernel.usage", version = 1)]
pub struct Usage {
    pub input: u64,
    pub output: u64,
    /// None 表示未知，Some(0) 表示供应商明确报告零。
    pub cache_read: Option<u64>,
    pub cache_write: Option<u64>,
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
pub struct Finish {
    pub reason: StopReason,
    /// 供应商原因最多保留 128 个 Unicode 标量。
    pub raw_reason: Option<String>,
}
#[derive(Clone, Copy, Debug, PartialEq, ComponentValue, PortableValue)]
#[component_value(name = "agent.kernel.stop_reason", version = 1)]
pub enum StopReason {
    Stop,
    ToolUse,
    Length,
    ContentFilter,
    Error,
    Aborted,
}
impl Finish {
    pub fn new(reason: StopReason) -> Self {
        Self {
            reason,
            raw_reason: None,
        }
    }
    pub fn stop() -> Self {
        Self::new(StopReason::Stop)
    }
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
pub struct Replay {
    pub domain: String,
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
pub enum ModelEvent {
    Delta(String),
    Content(ContentBlock),
    Call(Call),
    Usage(Usage),
    Replay(Replay),
    Finish(Finish),
}
