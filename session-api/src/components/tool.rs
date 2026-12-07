//! 受管客户端合同与真实后端委托；状态和注册权由宿主持有。
use crate::*;
use composition_compat::{
    Contract, GuestContext, ObjectRef, component_interface,
};

use futures_util::future::LocalBoxFuture;
use std::rc::Rc;
/// 授权后跨组件传递的一次调用，不由参数 JSON 反推运行身份
#[derive(
    composition_compat::ComponentValue, composition_compat::PortableValue,
)]
#[component_value(name = "agent.tool_invocation", version = 2)]
pub struct Invocation {
    /// 真实执行主体，普通会话不是业务 Task。
    pub subject: crate::ExecutionSubject,
    /// 执行 Agent ID
    pub agent: Id,
    /// 执行 Task ID
    pub task: Id,
    /// 精确 Run ID
    pub run: Id,
    /// 宿主已规范化并授权的工作区根
    pub workspace: crate::protocol::PathValue,
    /// 业务开放参数，仅在 JSON 边缘转换为 Data
    pub arguments: composition_compat::Data,
}
fn identity(name: &str) -> InterfaceId {
    InterfaceId {
        namespace: "agent".into(),
        name: name.into(),
        major: 4,
    }
}
/// 将精确工具名和 generation 绑定到固定执行 Shape，旧代次不能绑定同名新实现
pub fn contract(spec: &ToolSpec) -> Contract {
    let encoded = spec
        .name
        .as_bytes()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    ToolService::contract_at(identity(&format!(
        "tool_{encoded}_{}",
        spec.generation
    )))
}
/// 返回进度、取消和一次性实时授权观察者契约
pub fn observer_contract() -> Contract {
    ToolObserver::contract()
}

/// 宿主提供的ToolService真实操作。
pub trait ToolServiceBackend {
    /// 委托受管操作 execute。
    fn execute(
        &self,
        context: GuestContext,
        input: Invocation,
        observer: ObjectRef<ToolObserver>,
    ) -> LocalBoxFuture<'_, composition_compat::Result<Result<ToolOutput>>>;
}
/// 只持有后端委托的ToolService公开合同。
pub struct ToolService {
    backend: Rc<dyn ToolServiceBackend>,
}
impl ToolService {
    /// 绑定真实宿主后端。
    pub fn new(backend: Rc<dyn ToolServiceBackend>) -> Self {
        Self { backend }
    }
}
#[component_interface(namespace = "agent", name = "tool_template", version = 4)]
impl ToolService {
    /// 经真实后端执行 execute。
    pub async fn execute(
        &self,
        context: GuestContext,
        input: Invocation,
        observer: ObjectRef<ToolObserver>,
    ) -> composition_compat::Result<Result<ToolOutput>> {
        self.backend.execute(context, input, observer).await
    }
}
/// 宿主提供的ToolObserver真实操作。
pub trait ToolObserverBackend {
    /// 委托受管操作 cancelled。
    fn cancelled(&self) -> LocalBoxFuture<'_, composition_compat::Result<()>>;
    /// 委托受管操作 authorize。
    fn authorize(
        &self,
    ) -> LocalBoxFuture<'_, composition_compat::Result<Result<()>>>;
    /// 委托受管操作 progress。
    fn progress(
        &self,
        text: String,
    ) -> LocalBoxFuture<'_, composition_compat::Result<()>>;
}
/// 只持有后端委托的ToolObserver公开合同。
pub struct ToolObserver {
    backend: Rc<dyn ToolObserverBackend>,
}
impl ToolObserver {
    /// 绑定真实宿主后端。
    pub fn new(backend: Rc<dyn ToolObserverBackend>) -> Self {
        Self { backend }
    }
}
#[component_interface(namespace = "agent", name = "tool_observer", version = 2)]
impl ToolObserver {
    /// 经真实后端执行 cancelled。
    pub async fn cancelled(&self) -> composition_compat::Result<()> {
        self.backend.cancelled().await
    }
    /// 经真实后端执行 authorize。
    pub async fn authorize(&self) -> composition_compat::Result<Result<()>> {
        self.backend.authorize().await
    }
    /// 经真实后端执行 progress。
    pub async fn progress(
        &self,
        text: String,
    ) -> composition_compat::Result<()> {
        self.backend.progress(text).await
    }
}

use composition_compat::InterfaceId;

use composition_compat::ExportObject;
