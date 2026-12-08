//! 受管客户端合同与真实后端委托；状态和注册权由宿主持有。
use crate::*;
use composition_compat::{Data, component_interface};

use futures_util::future::LocalBoxFuture;
use std::rc::Rc;
/// 宿主私有ctx接口，普通组件清单禁止请求此权限。
pub const INTERFACE: &str = "agent.context_tools/v1";

/// 宿主提供的ContextTools真实操作。
pub trait ContextToolsBackend {
    /// 委托受管操作 execute。
    fn execute(
        &self,
        agent: Id,
        tool: String,
        arguments: Data,
    ) -> LocalBoxFuture<'_, composition_compat::Result<Result<Data>>>;
}
/// 只持有后端委托的ContextTools公开合同。
pub struct ContextTools {
    backend: Rc<dyn ContextToolsBackend>,
}
impl ContextTools {
    /// 绑定真实宿主后端。
    pub fn new(backend: Rc<dyn ContextToolsBackend>) -> Self {
        Self { backend }
    }
}
#[component_interface(namespace = "agent", name = "context_tools", version = 1)]
impl ContextTools {
    /// 经真实后端执行 execute。
    pub async fn execute(
        &self,
        agent: Id,
        tool: String,
        arguments: Data,
    ) -> composition_compat::Result<Result<Data>> {
        self.backend.execute(agent, tool, arguments).await
    }
}
