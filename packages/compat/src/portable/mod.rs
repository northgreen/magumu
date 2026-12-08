//! 同一业务声明的传输中立调用层；不创建Runtime或扩大依赖目录
pub mod assembly;
mod context;
pub mod factory;
mod local;
mod object;
mod prepared;
use crate::{Contract, ExportObject, LocalFuture, Result, Value};
pub use context::{CallBackend, CallContext, CallEffect, CallUndo};
pub use object::{Callback, ServiceObject, ServiceRef};
pub use prepared::PreparedExport;
use std::{rc::Rc, sync::Arc};
/// 本地导出桥的代码代次；此Rust类型不穿过ABI
pub type CodeOwner = composition_core::ActivationOwner;

/// 外部传输内的能力标识；只能由签发它的后端解码，不能兑换为宿主目录权限
#[derive(Clone)]
pub struct TransportCapability {
    domain: u64,
    target: u64,
    guest: bool,
    contract: Option<Arc<Contract>>,
    lease: Option<Arc<dyn std::any::Any + Send + Sync>>,
}
impl std::fmt::Debug for TransportCapability {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TransportCapability")
            .field("domain", &self.domain)
            .field("target", &self.target)
            .field("guest", &self.guest)
            .field("contract", &self.contract)
            .finish_non_exhaustive()
    }
}
impl TransportCapability {
    /// 后端适配器签发实例内标识；宿主装配不接受此值作为普通数据输入
    pub fn new(
        domain: u64,
        target: u64,
        guest: bool,
        contract: Option<Contract>,
    ) -> Self {
        Self {
            domain,
            target,
            guest,
            contract: contract.map(Arc::new),
            lease: None,
        }
    }
    /// 后端附加本地引用租约；仅在所属二进制内保活，不穿过 ABI
    pub fn with_lease<T>(mut self, lease: Arc<T>) -> Self
    where
        T: Send + Sync + 'static,
    {
        self.lease = Some(lease);
        self
    }
    /// 后端恢复自己附加的租约；类型不匹配时不提供任何权限
    pub fn lease<T: Send + Sync + 'static>(&self) -> Option<Arc<T>> {
        self.lease.clone()?.downcast().ok()
    }
    /// 检查实例归属后取得目标和方向；跨实例重用被明确拒绝
    pub fn target(&self, domain: u64) -> Result<(u64, bool)> {
        if self.domain != domain {
            return Err(crate::Error::InvalidOperation(
                "能力属于其他传输实例".into(),
            ));
        }
        Ok((self.target, self.guest))
    }
    /// 借用签发时冻结的契约；None只表示回调
    pub fn contract(&self) -> Option<&Contract> {
        self.contract.as_deref()
    }
}

/// 完整可移植接口的分派；只由显式portable接口实现，不筛除任何公开方法
pub trait PortableExport: ExportObject {
    /// 使用同一Contract分派全部方法，转换失败仍返回原释放责任
    fn dispatch_shared(
        self: Rc<Self>,
        context: CallContext,
        method: String,
        arguments: Vec<Value>,
    ) -> LocalFuture<Result<CallEffect<Value>>>;
}
/// 后端内部统一分派处理器；不跨ABI传trait或future
pub type CallHandler = Rc<
    dyn Fn(
        CallContext,
        String,
        Vec<Value>,
    ) -> LocalFuture<Result<CallEffect<Value>>>,
>;
/// 单参数回调处理器，回执由调用后端接管
pub type CallbackHandler =
    Rc<dyn Fn(CallContext, Value) -> LocalFuture<Result<CallEffect<Value>>>>;

/// 生成客户端的可移植绑定协议，依赖身份与契约只准备一次
pub trait PortableBinding: Sized + 'static {
    /// 默认版本化接口身份
    fn interface_id() -> crate::InterfaceId;
    /// 替换根身份但保留方法和名义类型
    fn contract_at(interface: crate::InterfaceId) -> Contract;
    /// 完整指纹检查，不把已知对象退化为Dynamic
    fn bind_shared(
        object: ServiceObject,
        context: CallContext,
        interface: crate::InterfaceId,
    ) -> Result<Self>;
}
