//! 受管客户端合同与真实后端委托；状态和注册权由宿主持有。
use crate::*;
use composition_compat::portable::{CallContext, ServiceRef};
use composition_compat::{LocalFuture, component_interface};
use futures_util::future::LocalBoxFuture;
use std::rc::Rc;
/// 外部执行模块的处理器，权限与事件只能经本次 observer 返回宿主。
pub type Handler = Rc<
    dyn Fn(
        CallContext,
        execution::Input,
        ServiceRef<execution_observer::Observer>,
    ) -> LocalFuture<Result<()>>,
>;
use crate::components::{execution, execution_observer};

/// 宿主提供的Provider真实操作。
pub trait ProviderBackend {
    /// 委托受管操作 execute。
    fn execute(
        &self,
        context: CallContext,
        input: execution::Input,
        observer: ServiceRef<execution_observer::Observer>,
    ) -> LocalBoxFuture<'_, composition_compat::Result<Result<()>>>;
}
/// 只持有后端委托的Provider公开合同。
pub struct Provider {
    backend: Rc<dyn ProviderBackend>,
}
impl Provider {
    /// 绑定真实宿主后端。
    pub fn new(handler: Handler) -> Self {
        Self {
            backend: Rc::new(CallbackBackend(handler)),
        }
    }
}
#[component_interface(
    namespace = "agent",
    name = "module_execution",
    version = 1,
    portable
)]
impl Provider {
    /// 经真实后端执行 execute。
    pub async fn execute(
        &self,
        context: CallContext,
        input: execution::Input,
        observer: ServiceRef<execution_observer::Observer>,
    ) -> composition_compat::Result<Result<()>> {
        self.backend.execute(context, input, observer).await
    }
}

struct CallbackBackend(Handler);
impl ProviderBackend for CallbackBackend {
    fn execute(
        &self,
        context: CallContext,
        input: execution::Input,
        observer: ServiceRef<execution_observer::Observer>,
    ) -> LocalBoxFuture<'_, composition_compat::Result<Result<()>>> {
        Box::pin(async move { Ok((self.0)(context, input, observer).await) })
    }
}
