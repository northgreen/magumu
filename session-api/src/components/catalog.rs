//! 受管客户端合同与真实后端委托；状态和注册权由宿主持有。
use crate::*;
use composition_compat::{
    Contract, GuestContext, TypedEffect, component_interface,
};

use futures_util::future::LocalBoxFuture;
use std::rc::Rc;
/// 应用级工具目录接口，不包含任意执行权限
pub const INTERFACE: &str = "agent.tools/v2";
/// 返回类型化工具快照与注册回执契约
pub fn contract() -> Contract {
    CatalogService::contract()
}

/// 宿主提供的CatalogService真实操作。
pub trait CatalogServiceBackend {
    /// 委托受管操作 snapshot。
    fn snapshot(
        &self,
    ) -> LocalBoxFuture<'_, composition_compat::Result<Vec<ToolSpec>>>;
    /// 委托受管操作 register。
    fn register(
        &self,
        caller: GuestContext,
        spec: ToolSpec,
    ) -> LocalBoxFuture<'_, composition_compat::Result<TypedEffect<Result<()>>>>;
}
/// 只持有后端委托的CatalogService公开合同。
pub struct CatalogService {
    backend: Rc<dyn CatalogServiceBackend>,
}
impl CatalogService {
    /// 绑定真实宿主后端。
    pub fn new(backend: Rc<dyn CatalogServiceBackend>) -> Self {
        Self { backend }
    }
}
#[component_interface(namespace = "agent", name = "tools", version = 2)]
impl CatalogService {
    /// 经真实后端执行 snapshot。
    pub async fn snapshot(&self) -> composition_compat::Result<Vec<ToolSpec>> {
        self.backend.snapshot().await
    }
    /// 经真实后端执行 register。
    pub async fn register(
        &self,
        caller: GuestContext,
        spec: ToolSpec,
    ) -> composition_compat::Result<TypedEffect<Result<()>>> {
        self.backend.register(caller, spec).await
    }
}

use composition_compat::ExportObject;
