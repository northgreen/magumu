//! 受管客户端合同与真实后端委托；状态和注册权由宿主持有。
use crate::*;
use composition_compat::{
    ComponentValue, Contract, GuestContext, TypedEffect, component_interface,
};

use super::Definition;
use futures_util::future::LocalBoxFuture;
use std::rc::Rc;
/// 独立目录协议；没有组件图或可信 approve 方法。
pub const INTERFACE: &str = "agent.capabilities/v1";
/// 供 MCP 等提供者声明依赖和跨语言绑定。
pub fn contract() -> Contract {
    CapabilityService::contract()
}

/// 已登记候选的可审查描述。
#[derive(Clone, Debug, ComponentValue, composition_compat::PortableValue)]
#[component_value(name = "agent.capability_candidate", version = 1)]
pub struct Candidate {
    /// 原始显式成员定义。
    pub definition: Definition,
    /// 发布时须精确匹配的版本。
    pub revision: u64,
    /// 可信宿主是否批准该版本。
    pub approved: bool,
}

/// 宿主提供的CapabilityService真实操作。
pub trait CapabilityServiceBackend {
    /// 委托受管操作 snapshot。
    fn snapshot(
        &self,
    ) -> LocalBoxFuture<'_, composition_compat::Result<Vec<Candidate>>>;
    /// 委托受管操作 register。
    fn register(
        &self,
        caller: GuestContext,
        definition: Definition,
    ) -> LocalBoxFuture<'_, composition_compat::Result<TypedEffect<Result<u64>>>>;
}
/// 只持有后端委托的CapabilityService公开合同。
pub struct CapabilityService {
    backend: Rc<dyn CapabilityServiceBackend>,
}
impl CapabilityService {
    /// 绑定真实宿主后端。
    pub fn new(backend: Rc<dyn CapabilityServiceBackend>) -> Self {
        Self { backend }
    }
}
#[component_interface(namespace = "agent", name = "capabilities", version = 1)]
impl CapabilityService {
    /// 经真实后端执行 snapshot。
    pub async fn snapshot(&self) -> composition_compat::Result<Vec<Candidate>> {
        self.backend.snapshot().await
    }
    /// 经真实后端执行 register。
    pub async fn register(
        &self,
        caller: GuestContext,
        definition: Definition,
    ) -> composition_compat::Result<TypedEffect<Result<u64>>> {
        self.backend.register(caller, definition).await
    }
}

use composition_compat::ExportObject;
