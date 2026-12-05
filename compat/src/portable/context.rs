//! 后端权威显式注入；调用、发布与清理都使用本次请求上下文
use super::{
    CallHandler, Callback, CallbackHandler, PortableExport, PreparedExport,
    ServiceObject,
};
use crate::{
    ComponentValue, Contract, ContractDescriptor, LocalFuture, Result, Value,
};
use std::rc::Rc;

/// 一次性清理，接收宿主签发的真实清理通道
pub type CallUndo = Box<dyn FnOnce(CallContext) -> LocalFuture<Result<()>>>;
/// 可移植结果与释放责任；值转换和业务失败不能抹去undo
pub struct CallEffect<T> {
    /// 成功结果或业务/转换错误
    pub value: Result<T>,
    /// 已获取资源的逆操作
    pub undo: Option<CallUndo>,
}
impl<T> CallEffect<T> {
    /// 无释放责任的结果
    pub fn read(value: T) -> Self {
        Self {
            value: Ok(value),
            undo: None,
        }
    }
    /// 绑定一次性清理责任
    pub fn new(value: T, undo: CallUndo) -> Self {
        Self {
            value: Ok(value),
            undo: Some(undo),
        }
    }
    /// 转换值但保留原回执，包括转换失败路径
    pub fn map<U>(self, convert: impl FnOnce(T) -> Result<U>) -> CallEffect<U> {
        CallEffect {
            value: self.value.and_then(convert),
            undo: self.undo,
        }
    }
}
impl<T: ComponentValue> CallEffect<T> {
    /// 直接转换为公共Value，不经过JSON
    pub fn erase(self) -> CallEffect<Value> {
        self.map(ComponentValue::into_value)
    }
}
/// 各二进制内部使用的后端接口，绝不直接穿过C ABI
pub trait CallBackend: 'static {
    /// 调用显式授予的能力；本次caller由后端保留
    fn invoke(
        &self,
        capability: Value,
        method: String,
        arguments: Vec<Value>,
    ) -> LocalFuture<Result<Value>>;
    /// 在当前代码owner下发布处理器，不能绑定到调用者代次
    fn publish(
        &self,
        contract: Contract,
        handler: CallHandler,
    ) -> Result<ServiceObject>;
    /// 发布已冻结描述；旧后端默认沿用原契约发布实现。
    fn publish_descriptor(
        &self,
        descriptor: ContractDescriptor,
        handler: CallHandler,
    ) -> Result<ServiceObject> {
        self.publish(descriptor.contract().clone(), handler)
    }
    /// 发布没有对象契约的单参数能力
    fn callback(&self, handler: CallbackHandler) -> Result<Callback>;
    /// 等待宿主计时器；不得阻塞SDK轮询
    fn sleep(&self, milliseconds: u64) -> LocalFuture<Result<()>>;
}
/// 不含全局目录、Runtime或任意宿主内存的正式调用上下文
#[derive(Clone)]
pub struct CallContext(Rc<dyn CallBackend>);
impl CallContext {
    /// 由可信后端适配器建立；业务组件不自行创建执行器
    pub fn new(backend: impl CallBackend) -> Self {
        Self(Rc::new(backend))
    }
    /// 使用显式能力调用；没有按名称读取宿主目录的接口
    pub async fn invoke(
        &self,
        capability: Value,
        method: &str,
        arguments: Vec<Value>,
    ) -> Result<Value> {
        self.0.invoke(capability, method.into(), arguments).await
    }
    /// 发布完整类型化接口，派生对象仍绑定创建者代码owner
    pub fn publish<T: PortableExport>(
        &self,
        value: Rc<T>,
    ) -> Result<ServiceObject> {
        self.publish_prepared(value, &PreparedExport::new()?)
    }
    /// 复用类型化描述，仍由本次上下文独立发布端点和代码 owner。
    pub fn publish_prepared<T: PortableExport>(
        &self,
        value: Rc<T>,
        prepared: &PreparedExport<T>,
    ) -> Result<ServiceObject> {
        self.0.publish_descriptor(
            prepared.descriptor.clone(),
            Rc::new(move |context, method, args| {
                value.clone().dispatch_shared(context, method, args)
            }),
        )
    }
    /// 多接口或动态根身份使用冻结的完整描述
    pub fn publish_at<T: PortableExport>(
        &self,
        value: Rc<T>,
        contract: Contract,
    ) -> Result<ServiceObject> {
        if T::contract_at(contract.interface.clone()).fingerprint()?
            != contract.fingerprint()?
        {
            return Err(crate::Error::ContractMismatch(
                "完整portable导出".into(),
            ));
        }
        self.0.publish(
            contract,
            Rc::new(move |context, method, args| {
                value.clone().dispatch_shared(context, method, args)
            }),
        )
    }
    /// 为后端/回调适配器发布具名处理器；不暴露本地资源句柄
    pub fn publish_handler(
        &self,
        contract: Contract,
        handler: CallHandler,
    ) -> Result<ServiceObject> {
        self.0.publish(contract, handler)
    }
    /// 可信回调适配器复用冻结描述；发布权仍由后端逐次检查。
    pub fn publish_handler_descriptor(
        &self,
        descriptor: ContractDescriptor,
        handler: CallHandler,
    ) -> Result<ServiceObject> {
        self.0.publish_descriptor(descriptor, handler)
    }
    pub(crate) fn callback(
        &self,
        handler: CallbackHandler,
    ) -> Result<Callback> {
        self.0.callback(handler)
    }
    /// 异步宿主计时；后端为共享通道上的并发等待非阻塞排队
    pub async fn sleep(&self, milliseconds: u64) -> Result<()> {
        self.0.sleep(milliseconds).await
    }
}
