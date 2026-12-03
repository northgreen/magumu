//! 执行身份、结构化失败与可移植终态。
use composition_compat::{ComponentValue, Data, PortableValue};

/// 一次独立执行的稳定身份，由调用者分配。
#[derive(
    Clone, Debug, PartialEq, Eq, PartialOrd, Ord, ComponentValue, PortableValue,
)]
#[component_value(name = "agent.kernel.execution_id", version = 1)]
pub struct ExecutionId(pub String);

/// 执行内调用身份；同一模型批次内必须唯一。
#[derive(
    Clone, Debug, PartialEq, Eq, PartialOrd, Ord, ComponentValue, PortableValue,
)]
#[component_value(name = "agent.kernel.invocation_id", version = 1)]
pub struct InvocationId(pub String);

/// 保留传输层分类，领域补充数据保存在 payload 中。
#[derive(Clone, Debug, PartialEq, ComponentValue, PortableValue)]
#[component_value(name = "agent.kernel.failure_kind", version = 1)]
pub enum FailureKind {
    CapabilityRevoked,
    Closed,
    Cancelled,
    Protocol,
    Contract,
    Provider,
    Storage,
    Conflict,
    Ownership,
    UnknownSequence,
    Http { status: u64 },
    Timeout { phase: String },
}

/// 内核及提供者之间共享的显式失败信封。
#[derive(Clone, Debug, PartialEq, ComponentValue, PortableValue)]
#[component_value(name = "agent.kernel.call_failure", version = 1)]
pub struct CallFailure {
    pub invocation: Option<InvocationId>,
    pub kind: FailureKind,
    pub domain: String,
    pub code: String,
    pub message: Box<str>,
    pub payload: Box<Data>,
}
impl CallFailure {
    /// 构造内核错误；领域实现可直接填写全部字段。
    pub fn kernel(kind: FailureKind, code: &str, message: &str) -> Self {
        Self {
            invocation: None,
            kind,
            domain: "agent.kernel".into(),
            code: code.into(),
            message: message.into(),
            payload: Box::new(Data::Null),
        }
    }
    pub fn cancelled() -> Self {
        Self::kernel(FailureKind::Cancelled, "cancelled", "执行已取消")
    }
    pub fn managed(error: composition_compat::Error) -> Self {
        crate::managed_failure::classify(error)
    }
    pub fn for_call(mut self, id: InvocationId) -> Self {
        self.invocation = Some(id);
        self
    }
}
pub type CallResult<T> = std::result::Result<T, CallFailure>;

/// 最终状态在执行 Scope 排空后进入 Drained 事实。
#[derive(Clone, Debug, PartialEq, ComponentValue, PortableValue)]
#[component_value(name = "agent.kernel.outcome", version = 1)]
pub enum Outcome {
    Completed,
    Stopped,
    Cancelled,
    Failed(CallFailure),
}

#[derive(Clone, Debug, PartialEq, ComponentValue, PortableValue)]
#[component_value(name = "agent.kernel.input", version = 1)]
pub struct Input {
    pub execution: ExecutionId,
}

/// 停止新准入与强取消分别传播。
#[derive(Clone, Debug, PartialEq, ComponentValue, PortableValue)]
#[component_value(name = "agent.kernel.control_state", version = 1)]
pub enum ControlState {
    Running,
    Stop,
    Cancel,
}
