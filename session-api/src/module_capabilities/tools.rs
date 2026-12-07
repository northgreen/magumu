//! 受管客户端合同与真实后端委托；状态和注册权由宿主持有。
use crate::*;
use composition_compat::portable::{CallContext, CallEffect, ServiceRef};
use composition_compat::{ComponentValue, LocalFuture, component_interface};
use futures_util::future::LocalBoxFuture;
use std::rc::Rc;
/// 模块工具处理器签名；调用输入及图片输出保留已知类型。
pub type Handler = Rc<
    dyn Fn(
        CallContext,
        crate::components::tool::Invocation,
        ServiceRef<ToolControl>,
    ) -> LocalFuture<Result<ToolOutput>>,
>;
/// 注册的精确代次及显式撤销对象；作用域清理也执行同一撤销。
#[derive(ComponentValue, composition_compat::PortableValue)]
#[component_value(name = "agent.module_tool_ticket", version = 1)]
pub struct Ticket {
    /// 宿主实际分配的 generation，不使用远端声明的代次。
    pub spec: ToolSpec,
    /// 只撤销本次注册的对象能力。
    pub lease: ServiceRef<ToolRegistration>,
}
pub use super::tool_session::{ToolSession, ToolSessionClient};

/// 宿主提供的ToolCallback真实操作。
pub trait ToolCallbackBackend {
    /// 委托受管操作 execute。
    fn execute(
        &self,
        context: CallContext,
        input: crate::components::tool::Invocation,
        control: ServiceRef<ToolControl>,
    ) -> LocalBoxFuture<'_, composition_compat::Result<Result<ToolOutput>>>;
}
/// 只持有后端委托的ToolCallback公开合同。
pub struct ToolCallback {
    backend: Rc<dyn ToolCallbackBackend>,
}
impl ToolCallback {
    /// 绑定真实宿主后端。
    pub fn new(handler: Handler) -> Self {
        Self {
            backend: Rc::new(CallbackBackend(handler)),
        }
    }
}
#[component_interface(
    namespace = "agent",
    name = "module_tool_callback",
    version = 1,
    portable
)]
impl ToolCallback {
    /// 经真实后端执行 execute。
    pub async fn execute(
        &self,
        context: CallContext,
        input: crate::components::tool::Invocation,
        control: ServiceRef<ToolControl>,
    ) -> composition_compat::Result<Result<ToolOutput>> {
        self.backend.execute(context, input, control).await
    }
}
/// 宿主提供的ToolControl真实操作。
pub trait ToolControlBackend {
    /// 委托受管操作 subscribe_cancel。
    fn subscribe_cancel(
        &self,
        context: CallContext,
        signal: ServiceRef<super::cancellation::StopSignal>,
    ) -> composition_compat::Result<CallEffect<()>>;
    /// 委托受管操作 is_cancelled。
    fn is_cancelled(&self) -> composition_compat::Result<bool>;
    /// 委托受管操作 cancelled。
    fn cancelled(&self) -> LocalBoxFuture<'_, composition_compat::Result<()>>;
    /// 委托受管操作 progress。
    fn progress(
        &self,
        text: String,
    ) -> LocalBoxFuture<'_, composition_compat::Result<()>>;
}
/// 只持有后端委托的ToolControl公开合同。
pub struct ToolControl {
    backend: Rc<dyn ToolControlBackend>,
}
impl ToolControl {
    /// 绑定真实宿主后端。
    pub fn new(backend: Rc<dyn ToolControlBackend>) -> Self {
        Self { backend }
    }
}
#[component_interface(
    namespace = "agent",
    name = "module_tool_control",
    version = 1,
    portable
)]
impl ToolControl {
    /// 经真实后端执行 subscribe_cancel。
    pub fn subscribe_cancel(
        &self,
        context: CallContext,
        signal: ServiceRef<super::cancellation::StopSignal>,
    ) -> composition_compat::Result<CallEffect<()>> {
        self.backend.subscribe_cancel(context, signal)
    }
    /// 经真实后端执行 is_cancelled。
    pub fn is_cancelled(&self) -> composition_compat::Result<bool> {
        self.backend.is_cancelled()
    }
    /// 经真实后端执行 cancelled。
    pub async fn cancelled(&self) -> composition_compat::Result<()> {
        self.backend.cancelled().await
    }
    /// 经真实后端执行 progress。
    pub async fn progress(
        &self,
        text: String,
    ) -> composition_compat::Result<()> {
        self.backend.progress(text).await
    }
}
/// 宿主提供的ToolRegistration真实操作。
pub trait ToolRegistrationBackend {
    /// 委托受管操作 revoke。
    fn revoke(
        &self,
    ) -> LocalBoxFuture<'_, composition_compat::Result<Result<()>>>;
}
/// 只持有后端委托的ToolRegistration公开合同。
pub struct ToolRegistration {
    backend: Rc<dyn ToolRegistrationBackend>,
}
impl ToolRegistration {
    /// 绑定真实宿主后端。
    pub fn new(backend: Rc<dyn ToolRegistrationBackend>) -> Self {
        Self { backend }
    }
}
#[component_interface(
    namespace = "agent",
    name = "module_tool_registration",
    version = 1,
    portable
)]
impl ToolRegistration {
    /// 经真实后端执行 revoke。
    pub async fn revoke(&self) -> composition_compat::Result<Result<()>> {
        self.backend.revoke().await
    }
}
/// 宿主提供的ToolRegistry真实操作。
pub trait ToolRegistryBackend {
    /// 委托受管操作 open。
    fn open(
        &self,
        context: CallContext,
    ) -> composition_compat::Result<CallEffect<ServiceRef<ToolSession>>>;
    /// 委托受管操作 register。
    fn register(
        &self,
        context: CallContext,
        spec: ToolSpec,
        callback: ServiceRef<ToolCallback>,
    ) -> LocalBoxFuture<
        '_,
        composition_compat::Result<CallEffect<Result<Ticket>>>,
    >;
    /// 委托受管操作 ready。
    fn ready(
        &self,
    ) -> LocalBoxFuture<'_, composition_compat::Result<Result<()>>>;
}
/// 只持有后端委托的ToolRegistry公开合同。
pub struct ToolRegistry {
    backend: Rc<dyn ToolRegistryBackend>,
}
impl ToolRegistry {
    /// 绑定真实宿主后端。
    pub fn new(backend: Rc<dyn ToolRegistryBackend>) -> Self {
        Self { backend }
    }
}
#[component_interface(
    namespace = "agent",
    name = "module_tools",
    version = 1,
    portable
)]
impl ToolRegistry {
    /// 经真实后端执行 open。
    pub fn open(
        &self,
        context: CallContext,
    ) -> composition_compat::Result<CallEffect<ServiceRef<ToolSession>>> {
        self.backend.open(context)
    }
    /// 经真实后端执行 register。
    pub async fn register(
        &self,
        context: CallContext,
        spec: ToolSpec,
        callback: ServiceRef<ToolCallback>,
    ) -> composition_compat::Result<CallEffect<Result<Ticket>>> {
        self.backend.register(context, spec, callback).await
    }
    /// 经真实后端执行 ready。
    pub async fn ready(&self) -> composition_compat::Result<Result<()>> {
        self.backend.ready().await
    }
}

struct CallbackBackend(Handler);
impl ToolCallbackBackend for CallbackBackend {
    fn execute(
        &self,
        context: CallContext,
        input: crate::components::tool::Invocation,
        control: ServiceRef<ToolControl>,
    ) -> LocalBoxFuture<'_, composition_compat::Result<Result<ToolOutput>>>
    {
        Box::pin(async move { Ok((self.0)(context, input, control).await) })
    }
}
