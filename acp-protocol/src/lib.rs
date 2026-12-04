//! ACP 的拥有型传输及调用声明；宿主无需链接官方协议 SDK。
use composition_compat::{
    component_interface,
    portable::{CallContext, ServiceRef},
};
use magumu_orchestration::{
    LocalFuture, Result,
    components::{execution, execution_observer::Observer},
    module_capabilities::coordinator::CoordinatorSession,
};
use std::rc::Rc;

/// 有界字节交换的返回值；空 bytes 与 eof 分开表达。
#[derive(
    composition_compat::ComponentValue, composition_compat::PortableValue,
)]
#[component_value(name = "agent.acp_bytes", version = 1)]
pub struct Packet {
    /// 本次接收的拥有型字节，最多 64KiB。
    pub bytes: composition_compat::Bytes,
    /// 原传输已结束，剩余 bytes 仍须处理。
    pub eof: bool,
}
/// 宿主管理的字节端点；协议解释始终留在模块。
pub struct Transport(pub Rc<dyn ByteTransport>);
/// 原端点的限域 IO 与真实回收实现。
pub trait ByteTransport {
    /// 单次有界交换；取消必须唤醒等待。
    fn exchange(&self, bytes: Vec<u8>) -> LocalFuture<Result<Packet>>;
    /// 排空并回收所拥有资源，允许重复调用。
    fn close(&self) -> LocalFuture<Result<()>>;
}
#[component_interface(
    namespace = "agent",
    name = "acp_transport",
    version = 1,
    portable
)]
impl Transport {
    /// 输入与输出均为拥有型字节，绝无宿主裸句柄。
    pub async fn exchange(
        &self,
        bytes: composition_compat::Bytes,
    ) -> composition_compat::Result<Result<Packet>> {
        Ok(self.0.exchange(bytes.0).await)
    }
    /// 等待真实端点关闭及子进程核销。
    pub async fn close(&self) -> composition_compat::Result<Result<()>> {
        Ok(self.0.close().await)
    }
}
/// SDK 模块的实现入口，只包含可移植业务 DTO。
pub trait Protocol {
    /// 使用原协调器连接运行服务端。
    fn serve(
        &self,
        context: CallContext,
        transport: ServiceRef<Transport>,
        coordinator: ServiceRef<CoordinatorSession>,
        workspace: magumu_orchestration::protocol::PathValue,
        role: String,
        model: String,
    ) -> LocalFuture<Result<()>>;
    /// 使用原 Run 的观察对象运行外部 agent。
    fn execute(
        &self,
        context: CallContext,
        transport: ServiceRef<Transport>,
        input: execution::Input,
        observer: ServiceRef<Observer>,
        images: Vec<composition_compat::Bytes>,
    ) -> LocalFuture<Result<()>>;
}
/// 宿主与 DLL 共用的唯一调用表，无 SDK 或业务调度器。
pub struct Acp(pub Rc<dyn Protocol>);
#[component_interface(namespace = "agent", name = "acp", version = 2, portable)]
impl Acp {
    /// 双向 stdio 服务端，连接结束前排空原任务。
    pub async fn serve(
        &self,
        context: CallContext,
        transport: ServiceRef<Transport>,
        coordinator: ServiceRef<CoordinatorSession>,
        workspace: magumu_orchestration::protocol::PathValue,
        role: String,
        model: String,
    ) -> composition_compat::Result<Result<()>> {
        Ok(self
            .0
            .serve(context, transport, coordinator, workspace, role, model)
            .await)
    }
    /// 完整外部执行，保持真实 Run 和原权限观察者。
    pub async fn execute(
        &self,
        context: CallContext,
        transport: ServiceRef<Transport>,
        input: execution::Input,
        observer: ServiceRef<Observer>,
        images: Vec<composition_compat::Bytes>,
    ) -> composition_compat::Result<Result<()>> {
        Ok(self
            .0
            .execute(context, transport, input, observer, images)
            .await)
    }
}
