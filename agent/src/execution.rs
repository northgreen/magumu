//! 执行身份、结构化失败与可移植终态。
use composition_compat::{ComponentValue, Data, PortableValue};

/// 一次独立执行的稳定身份，由调用者分配。
#[derive(
    Clone, Debug, PartialEq, Eq, PartialOrd, Ord, ComponentValue, PortableValue,
)]
#[component_value(name = "agent.kernel.execution_id", version = 1)]
pub struct ExecutionId(pub String);

/// 执行内调用身份；同一模型批次内必须唯一。
/// 内核还检查跨轮复用；已失败的候选调用同样占用其身份。
#[derive(
    Clone, Debug, PartialEq, Eq, PartialOrd, Ord, ComponentValue, PortableValue,
)]
#[component_value(name = "agent.kernel.invocation_id", version = 1)]
pub struct InvocationId(pub String);

/// 保留传输层分类，领域补充数据保存在 payload 中。
#[derive(Clone, Debug, PartialEq, ComponentValue, PortableValue)]
#[component_value(name = "agent.kernel.failure_kind", version = 2)]
pub enum FailureKind {
    /// 受管调用所需的能力授权已撤销。
    CapabilityRevoked,
    /// 目标或所属运行时已经关闭。
    Closed,
    /// 执行被取消，或调用所依赖的激活已失效。
    Cancelled,
    /// 当前请求被新输入中断，执行可在事实确认后继续下一轮。
    Interrupted,
    /// 事件顺序、模型终态或结果配对违反协议。
    Protocol,
    /// 工具绑定、接口或输入值违反声明的契约。
    Contract,
    /// 模型、工具或受管提供者报告执行失败。
    Provider,
    /// 事实记录或确认等存储操作失败。
    Storage,
    /// 修订、重复事实或执行状态与预期冲突。
    Conflict,
    /// 执行身份、签发者代次或确认回执归属失配。
    Ownership,
    /// 确认请求引用了所有者未签发的序号。
    UnknownSequence,
    /// HTTP 提供者返回的状态失败。
    Http {
        /// 原始 HTTP 状态码。
        status: u64,
    },
    /// 指定执行阶段的等待超时。
    Timeout {
        /// 超时所在的阶段标签，供诊断定位。
        phase: String,
    },
}

/// 内核及提供者之间共享的显式失败信封。
#[derive(Clone, Debug, PartialEq, ComponentValue, PortableValue)]
#[component_value(name = "agent.kernel.call_failure", version = 1)]
pub struct CallFailure {
    /// 关联的工具调用身份；执行级失败可以为空。
    pub invocation: Option<InvocationId>,
    /// 供控制流匹配的结构化失败类别。
    pub kind: FailureKind,
    /// 签发错误码的领域，例如 `agent.kernel`。
    pub domain: String,
    /// 领域内的机器可读错误码，应与领域一起解释。
    pub code: String,
    /// 面向使用者的说明；分类逻辑应匹配类别与错误码。
    pub message: Box<str>,
    /// 领域附加数据；存储失败可携带失败序号及原始载荷。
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
    /// 创建尚未关联具体工具身份的内核取消失败。
    pub fn cancelled() -> Self {
        Self::kernel(FailureKind::Cancelled, "cancelled", "执行已取消")
    }
    /// 按受管错误枚举转换类别，保留来源领域与结构化细节。
    pub fn managed(error: composition_compat::Error) -> Self {
        crate::managed_failure::classify(error)
    }
    /// 将此失败关联到指定调用，供批次回复与原调用配对。
    pub fn for_call(mut self, id: InvocationId) -> Self {
        self.invocation = Some(id);
        self
    }
}
/// 领域调用结果；受管接口外层另用兼容层结果表达分派失败。
pub type CallResult<T> = std::result::Result<T, CallFailure>;

/// 最终状态在执行 Scope 排空后进入 Drained 事实。
#[derive(Clone, Debug, PartialEq, ComponentValue, PortableValue)]
#[component_value(name = "agent.kernel.outcome", version = 1)]
pub enum Outcome {
    /// 轮次来源已声明执行正常完成。
    Completed,
    /// 新准入已停止，已接受工作完成排空。
    Stopped,
    /// 强取消已传播，已接受工作完成排空。
    Cancelled,
    /// 执行、排空或最终事实确认出现显式失败。
    Failed(CallFailure),
}

#[derive(Clone, Debug, PartialEq, ComponentValue, PortableValue)]
#[component_value(name = "agent.kernel.input", version = 1)]
/// 启动一次内核循环所需的执行身份。
pub struct Input {
    /// 本次运行及其全部事实共用的稳定身份。
    pub execution: ExecutionId,
}

/// 停止新准入与强取消分别传播。
#[derive(Clone, Debug, PartialEq, ComponentValue, PortableValue)]
#[component_value(name = "agent.kernel.control_state", version = 1)]
pub enum ControlState {
    /// 允许继续准备模型和准入工具调用。
    Running,
    /// 停止新增准入，让已接受调用协作完成并排空。
    Stop,
    /// 请求已接受调用协作取消；返回前仍须排空。
    Cancel,
}
