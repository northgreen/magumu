//! 受管客户端合同与真实后端委托；状态和注册权由宿主持有。
pub use super::coordinator_session::{
    CoordinatorSession, CoordinatorSessionClient,
};
use crate::*;
use composition_compat::portable::{CallContext, CallEffect, ServiceRef};
use composition_compat::{ComponentValue, PortableValue, component_interface};
use futures_util::future::LocalBoxFuture;
use std::rc::Rc;

/// ACP 单轮轮询结果，所有字段来自同一次 Actor 读取。
#[derive(ComponentValue, PortableValue)]
#[component_value(name = "agent.acp_turn", version = 1)]
pub struct PromptTurn {
    /// 当前 Actor 事件序号。
    pub sequence: u64,
    /// 所选会话轮次的调度状态。
    pub state: TaskState,
    /// 轮次最近一次尝试的流式投影。
    pub run: Option<PromptRun>,
}

/// 所选 Run 当前可投递给 ACP 的事实。
#[derive(ComponentValue, PortableValue)]
#[component_value(name = "agent.acp_run", version = 1)]
pub struct PromptRun {
    /// 已累计模型正文。
    pub text: String,
    /// 当前尝试的工具执行。
    pub tools: Vec<ToolExecution>,
    /// 当前尝试中未回答且仍有效的交互。
    pub pending: Vec<Interaction>,
}

/// 宿主提供的Coordinator真实操作。
pub trait CoordinatorBackend {
    /// 委托受管操作 open。
    fn open(
        &self,
        context: CallContext,
    ) -> composition_compat::Result<CallEffect<ServiceRef<CoordinatorSession>>>;
    /// 委托受管操作 command。
    fn command(
        &self,
        command: Command,
    ) -> LocalBoxFuture<'_, composition_compat::Result<Result<Id>>>;
    /// 委托受管操作 cancel_current。
    fn cancel_current(
        &self,
        agent: Id,
    ) -> LocalBoxFuture<'_, composition_compat::Result<Result<()>>>;
    /// 委托受管操作 cancelled。
    fn cancelled(&self) -> LocalBoxFuture<'_, composition_compat::Result<()>>;
}
/// 只持有后端委托的Coordinator公开合同。
pub struct Coordinator {
    backend: Rc<dyn CoordinatorBackend>,
}
impl Coordinator {
    /// 绑定真实宿主后端。
    pub fn new(backend: Rc<dyn CoordinatorBackend>) -> Self {
        Self { backend }
    }
}
#[component_interface(
    namespace = "agent",
    name = "module_coordinator",
    version = 4,
    portable
)]
impl Coordinator {
    /// 经真实后端执行 open。
    pub fn open(
        &self,
        context: CallContext,
    ) -> composition_compat::Result<CallEffect<ServiceRef<CoordinatorSession>>>
    {
        self.backend.open(context)
    }
    /// 经真实后端执行 command。
    pub async fn command(
        &self,
        command: Command,
    ) -> composition_compat::Result<Result<Id>> {
        self.backend.command(command).await
    }
    /// 经真实后端执行 cancel_current。
    pub async fn cancel_current(
        &self,
        agent: Id,
    ) -> composition_compat::Result<Result<()>> {
        self.backend.cancel_current(agent).await
    }
    /// 经真实后端执行 cancelled。
    pub async fn cancelled(&self) -> composition_compat::Result<()> {
        self.backend.cancelled().await
    }
}
