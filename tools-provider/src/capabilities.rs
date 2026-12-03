//! 外围签发的调用能力；工具提供者只消费受管接口。
use crate::{Result as ToolResult, ToolSpec};
use composition_compat::{ComponentValue, LocalFuture, PortableValue, Result};
use composition_compat::{
    component_interface,
    portable::{CallContext, ServiceRef},
};
use magumu_agent::{Control, ExecutionId, InvocationId};
use std::rc::Rc;

/// 本地实现回调，跨组件只传宏生成的服务引用。
pub type Handler<I, O> =
    Rc<dyn Fn(CallContext, I) -> LocalFuture<Result<ToolResult<O>>>>;

/// 精确工具调用，业务身份由外围投影保存。
#[derive(Clone, ComponentValue, PortableValue)]
#[component_value(name = "tools.invocation", version = 1)]
pub struct Invocation {
    /// 中立执行身份。
    pub execution: ExecutionId,
    /// 中立调用身份。
    pub invocation: InvocationId,
    /// 工具精确名。
    pub name: String,
    /// 已冻结的注册代次。
    pub generation: u64,
    /// 纯数据参数。
    pub arguments: composition_compat::Data,
}

/// 锁后实时授权；唯一权限权威由外围持有。
pub struct Authorization(pub Handler<Invocation, ()>);
#[component_interface(
    namespace = "tools",
    name = "authorization",
    version = 1,
    portable
)]
impl Authorization {
    /// 外围校验租约、代次、父域与当前权限后返回。
    pub async fn check(
        &self,
        ctx: CallContext,
        invocation: Invocation,
    ) -> Result<ToolResult<()>> {
        (self.0)(ctx, invocation).await
    }
}

/// 进度反馈，失败保留在受管调用链。
pub struct Progress(pub Handler<String, ()>);
#[component_interface(
    namespace = "tools",
    name = "progress",
    version = 1,
    portable
)]
impl Progress {
    /// 瞬时反馈只携正文，身份绑定在外围能力实例。
    pub async fn publish(
        &self,
        ctx: CallContext,
        message: String,
    ) -> Result<ToolResult<()>> {
        (self.0)(ctx, message).await
    }
}

/// 工具调用的最小受管能力集合。
#[derive(Clone, ComponentValue, PortableValue)]
#[component_value(name = "tools.capabilities", version = 1)]
pub struct Capabilities {
    /// 已授予根的路径和互斥能力。
    pub workspace: ServiceRef<crate::workspace::Workspace>,
    /// 锁后复核能力，由外围签发。
    pub authorization: ServiceRef<Authorization>,
    /// 实际进程登记与核销，配额归外围。
    pub resources: ServiceRef<crate::resources::Accounting>,
    /// 进度能力。
    pub progress: ServiceRef<Progress>,
    /// 中立取消控制。
    pub control: Control,
}

/// 工具目录只读接口，默认合同无注册或执行副作用。
pub struct Catalog(pub Handler<(), Vec<ToolSpec>>);
#[component_interface(
    namespace = "tools",
    name = "catalog",
    version = 1,
    portable
)]
impl Catalog {
    /// 取得按名称排序的快照；快照仅用于发现。
    pub async fn snapshot(
        &self,
        ctx: CallContext,
    ) -> Result<ToolResult<Vec<ToolSpec>>> {
        (self.0)(ctx, ()).await
    }
}

/// 冻结工具声明与精确调用由目录边缘联合校验。
pub struct Executor(
    pub Handler<(Invocation, Capabilities), magumu_agent::content::ToolOutput>,
);
#[component_interface(
    namespace = "tools",
    name = "executor",
    version = 1,
    portable
)]
impl Executor {
    /// 返回前排空工具与取消订阅，保持原错误分类。
    pub async fn execute(
        &self,
        ctx: CallContext,
        invocation: Invocation,
        capabilities: Capabilities,
    ) -> Result<ToolResult<magumu_agent::content::ToolOutput>> {
        (self.0)(ctx, (invocation, capabilities)).await
    }
}
