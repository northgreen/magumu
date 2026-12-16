//! 受管客户端合同与真实后端委托；状态和注册权由宿主持有。
use super::coordinator::PromptTurn;
use crate::*;
use composition_compat::component_interface;

use futures_util::future::LocalBoxFuture;
use std::rc::Rc;

/// 宿主提供的CoordinatorSession真实操作。
pub trait CoordinatorSessionBackend {
    /// 委托受管操作 command。
    fn command(
        &self,
        command: Command,
    ) -> LocalBoxFuture<'_, composition_compat::Result<Result<Id>>>;
    /// 委托受管单轮查询。
    fn prompt_turn(
        &self,
        agent: Id,
        turn: Id,
        after: Option<u64>,
    ) -> LocalBoxFuture<
        '_,
        composition_compat::Result<Result<Option<PromptTurn>>>,
    >;
    /// 查询连接所有的 Agent 是否正在运行。
    fn agent_busy(
        &self,
        agent: Id,
    ) -> LocalBoxFuture<'_, composition_compat::Result<Result<bool>>>;
    /// 等待原 Journal 确认。
    fn durable(
        &self,
    ) -> LocalBoxFuture<'_, composition_compat::Result<Result<()>>>;
    /// 委托受管操作 cancel_current。
    fn cancel_current(
        &self,
        agent: Id,
    ) -> LocalBoxFuture<'_, composition_compat::Result<Result<()>>>;
    /// 委托受管操作 cancelled。
    fn cancelled(&self) -> LocalBoxFuture<'_, composition_compat::Result<()>>;
    /// 委托受管操作 close。
    fn close(
        &self,
    ) -> LocalBoxFuture<'_, composition_compat::Result<Result<()>>>;
}
/// 只持有后端委托的CoordinatorSession公开合同。
pub struct CoordinatorSession {
    backend: Rc<dyn CoordinatorSessionBackend>,
}
impl CoordinatorSession {
    /// 绑定真实宿主后端。
    pub fn new(backend: Rc<dyn CoordinatorSessionBackend>) -> Self {
        Self { backend }
    }
}
#[component_interface(
    namespace = "agent",
    name = "module_coordinator_session",
    version = 4,
    portable
)]
impl CoordinatorSession {
    /// 经真实后端执行 command。
    pub async fn command(
        &self,
        command: Command,
    ) -> composition_compat::Result<Result<Id>> {
        self.backend.command(command).await
    }
    /// 读取所选轮次；事件序号未推进时返回 None。
    pub async fn prompt_turn(
        &self,
        agent: Id,
        turn: Id,
        after: Option<u64>,
    ) -> composition_compat::Result<Result<Option<PromptTurn>>> {
        self.backend.prompt_turn(agent, turn, after).await
    }
    /// 查询连接所有的 Agent 是否正在运行；已移除则返回 false。
    pub async fn agent_busy(
        &self,
        agent: Id,
    ) -> composition_compat::Result<Result<bool>> {
        self.backend.agent_busy(agent).await
    }
    /// 等待原 Journal 确认已接受的变更。
    pub async fn durable(&self) -> composition_compat::Result<Result<()>> {
        self.backend.durable().await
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
    /// 经真实后端执行 close。
    pub async fn close(&self) -> composition_compat::Result<Result<()>> {
        self.backend.close().await
    }
}
