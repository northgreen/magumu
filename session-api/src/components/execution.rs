//! 受管客户端合同与真实后端委托；状态和注册权由宿主持有。
use crate::*;
use composition_compat::{
    ComponentValue, Data, GuestContext, ObjectRef, component_interface,
};

use futures_util::future::LocalBoxFuture;
use std::rc::Rc;
/// 应用装配的完整执行提供者目录，受管调用仍属于真实 Run。
pub const INTERFACE: &str = "agent.execution/v2";

/// 一次真实执行的冻结输入，guidance仅是显式宿主用户层说明。
#[derive(Clone, Debug, ComponentValue, composition_compat::PortableValue)]
#[component_value(name = "agent.external_input", version = 1)]
pub struct Input {
    /// 外部提供者键。
    pub backend: String,
    /// 稳定 Agent 身份。
    pub agent: Id,
    /// 本次任务。
    pub task: Id,
    /// 本次尝试。
    pub run: Id,
    /// 取消/交接后失效的执行租约。
    pub lease: u64,
    /// 已规范化的可信工作区。
    pub workspace: crate::protocol::PathValue,
    /// 用户正文。
    pub prompt: String,
    /// 本Agent先前会话原文，作为用户层历史数据交给新外部会话。
    pub history: Vec<Message>,
    /// 显式用户附件。
    pub blocks: Vec<ContentBlock>,
    /// 不能替换外部Agent的system，仅作为用户层host guidance。
    pub guidance: String,
}

/// 远端报告事实；从不作为本地工具执行证明。
#[derive(Clone, Debug, ComponentValue, composition_compat::PortableValue)]
#[component_value(name = "agent.remote_report", version = 1)]
pub struct Report {
    /// 外部调用ID，与Run组合定位。
    pub id: String,
    /// 仅作展示标题。
    pub title: String,
    /// 远端原始状态。
    pub status: String,
    /// 远端原始输入数据。
    pub input: Data,
    /// 远端原始输出数据。
    pub output: Data,
}

/// 宿主提供的Execution真实操作。
pub trait ExecutionBackend {
    /// 委托受管操作 execute。
    fn execute(
        &self,
        context: GuestContext,
        input: Input,
        observer: ObjectRef<super::execution_observer::Observer>,
    ) -> LocalBoxFuture<'_, composition_compat::Result<Result<()>>>;
}
/// 只持有后端委托的Execution公开合同。
pub struct Execution {
    backend: Rc<dyn ExecutionBackend>,
}
impl Execution {
    /// 绑定真实宿主后端。
    pub fn new(backend: Rc<dyn ExecutionBackend>) -> Self {
        Self { backend }
    }
}
#[component_interface(namespace = "agent", name = "execution", version = 2)]
impl Execution {
    /// 经真实后端执行 execute。
    pub async fn execute(
        &self,
        context: GuestContext,
        input: Input,
        observer: ObjectRef<super::execution_observer::Observer>,
    ) -> composition_compat::Result<Result<()>> {
        self.backend.execute(context, input, observer).await
    }
}
