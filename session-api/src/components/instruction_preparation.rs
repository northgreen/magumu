//! Agent 生命周期指令准备的受管合同。
use crate::{Id, Result, instructions::InstructionScope};
use composition_compat::component_interface;
use futures_util::future::LocalBoxFuture;
use std::rc::Rc;

/// 可选的宿主指令准备能力；未装配来源的运行时可以省略。
pub const INTERFACE: &str = "agent.instruction_preparation/v2";

/// 宿主负责来源读取与不可变快照存储，运行时负责真实会话身份。
pub trait InstructionPreparationBackend {
    /// 释放会话登记；继承者继续持有共享正文。
    fn release(
        &self,
        session: Id,
    ) -> LocalBoxFuture<'_, composition_compat::Result<Result<()>>>;
    /// 新 Agent 创建提交前冻结来源；已有目标须保留原快照。
    fn freeze(
        &self,
        session: Id,
        scope: InstructionScope,
    ) -> LocalBoxFuture<'_, composition_compat::Result<Result<()>>>;

    /// 同一 Agent 清空历史时沿用原快照，源会话缺失须显式失败。
    fn inherit(
        &self,
        session: Id,
        source: Id,
    ) -> LocalBoxFuture<'_, composition_compat::Result<Result<()>>>;
}

/// 指令准备服务的公开名义合同。
pub struct InstructionPreparationService {
    backend: Rc<dyn InstructionPreparationBackend>,
}
impl InstructionPreparationService {
    /// 绑定宿主实现；调用仍通过受管组件作用域。
    pub fn new(backend: Rc<dyn InstructionPreparationBackend>) -> Self {
        Self { backend }
    }
}
#[component_interface(
    namespace = "agent",
    name = "instruction_preparation",
    version = 2
)]
impl InstructionPreparationService {
    /// 释放会话的冻结正文登记。
    pub async fn release(
        &self,
        session: Id,
    ) -> composition_compat::Result<Result<()>> {
        self.backend.release(session).await
    }
    /// 冻结新 Agent 的来源，恢复时在 ready 前调用。
    pub async fn freeze(
        &self,
        session: Id,
        scope: InstructionScope,
    ) -> composition_compat::Result<Result<()>> {
        self.backend.freeze(session, scope).await
    }

    /// 将现有 Agent 的冻结快照关联到新会话键。
    pub async fn inherit(
        &self,
        session: Id,
        source: Id,
    ) -> composition_compat::Result<Result<()>> {
        self.backend.inherit(session, source).await
    }
}
