//! 完整 ACP Agent 提供者的可移植执行边界，复用真实 Run 与权限观察者。
use crate::{
    LocalFuture, Result,
    components::{execution, execution_observer},
};
use composition_compat::{
    GuestContext, ObjectRef, component_interface,
    portable::{CallContext, ServiceRef},
};
use std::rc::Rc;

/// 外部执行模块的处理器，权限与事件只能经本次 observer 返回宿主。
pub type Handler = Rc<
    dyn Fn(
        CallContext,
        execution::Input,
        ServiceRef<execution_observer::Observer>,
    ) -> LocalFuture<Result<()>>,
>;

/// 模块发布的完整 Agent 提供者，不是 Model.generate 的替代实现。
pub struct Provider {
    handler: Handler,
}
impl Provider {
    /// 包装同一业务执行函数，供内置与外置部署共同使用。
    pub fn new(handler: Handler) -> Self {
        Self { handler }
    }
}
#[component_interface(
    namespace = "agent",
    name = "module_execution",
    version = 1,
    portable
)]
impl Provider {
    /// 执行真实 Run，返回前必须回收协议连接、进程和权限回调。
    pub async fn execute(
        &self,
        context: CallContext,
        input: execution::Input,
        observer: ServiceRef<execution_observer::Observer>,
    ) -> composition_compat::Result<Result<()>> {
        Ok((self.handler)(context, input, observer).await)
    }
}
struct HostProvider(ServiceRef<Provider>);
impl execution::AgentProvider for HostProvider {
    fn execute(
        &self,
        context: GuestContext,
        input: execution::Input,
        observer: ObjectRef<execution_observer::Observer>,
    ) -> LocalFuture<Result<()>> {
        let provider = self.0.clone();
        Box::pin(async move {
            let client = ProviderClient::new(provider.object, context)
                .map_err(foreign)?;
            let observer =
                ServiceRef::new(observer.object.into()).map_err(foreign)?;
            client.execute(input, observer).await.map_err(foreign)?
        })
    }
}

/// 将显式授予的可移植对象放入现有 Execution 目录，不增加组合根。
pub fn host_provider(
    provider: ServiceRef<Provider>,
) -> Rc<dyn execution::AgentProvider> {
    Rc::new(HostProvider(provider))
}
fn foreign(error: composition_compat::Error) -> crate::Error {
    crate::Error::Protocol(error.to_string())
}
