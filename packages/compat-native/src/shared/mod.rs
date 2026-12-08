//! 正式中立接口到ABI v2的完整适配，不使用纯数据方法筛选
mod codec;
pub(crate) mod error;
#[cfg(test)]
mod tests;
use crate::{
    Wire,
    sdk::{Host, Inverse, Module, NativeEffect, NativeFuture},
};
use composition_compat::{
    ComponentValue, Contract, Error, LocalFuture, Result, Value,
    portable::{
        CallBackend, CallContext, CallEffect, CallHandler, Callback,
        CallbackHandler, PortableExport, ServiceObject,
    },
};
use futures_util::lock::Mutex;
use std::rc::Rc;

impl Host {
    /// 为本次SDK调用构造中立上下文；不创建Tokio或Application
    pub fn call_context(&self) -> CallContext {
        CallContext::new(NativeBackend(self.clone(), Rc::new(Mutex::new(()))))
    }
}
#[derive(Clone)]
struct NativeBackend(Host, Rc<Mutex<()>>);
impl CallBackend for NativeBackend {
    fn invoke(
        &self,
        capability: Value,
        method: String,
        arguments: Vec<Value>,
    ) -> LocalFuture<Result<Value>> {
        let host = self.0.clone();
        let channel = self.1.clone();
        Box::pin(async move {
            let mut encoding = codec::Encoding::default();
            let capability = encoding.encode(capability, host.domain())?;
            let args = arguments
                .into_iter()
                .map(|v| encoding.encode(v, host.domain()))
                .collect::<Result<Vec<_>>>()?;
            // Host只有一个待恢复槽；中立客户端的并发调用非阻塞排队，
            // 不把SDK的busy限制泄漏成业务语义差异。使用无runtime的锁，
            // 避免Tokio协作预算在宿主线程登记模块TLS析构器而钉住映像。
            let _channel = channel.lock().await;
            let output = match capability {
                capability @ (Wire::Host(_) | Wire::Guest(_)) => {
                    host.call_exported(
                        0,
                        "$invoke_shared".into(),
                        vec![
                            capability,
                            Wire::String(method),
                            Wire::List(args),
                        ],
                        encoding.0,
                    )
                    .await
                }
                _ => return Err(Error::ValueType("call capability")),
            }
            .map_err(error::decode)?;
            codec::decode_owned(output, &host)
        })
    }
    fn publish(
        &self,
        contract: Contract,
        handler: CallHandler,
    ) -> Result<ServiceObject> {
        let expected = contract.clone();
        let wire = self
            .0
            .object(contract, move |host, method, args| {
                dispatch_native(
                    host,
                    expected.clone(),
                    handler.clone(),
                    method,
                    args,
                )
            })
            .map_err(Error::NativeRemote)?;
        self.0.claim_local(&wire);
        ServiceObject::from_value(codec::decode_owned(wire, &self.0)?)
    }
    fn callback(&self, handler: CallbackHandler) -> Result<Callback> {
        let wire = self
            .0
            .callback(move |host, value| {
                dispatch_callback(host, value, handler.clone())
            })
            .map_err(Error::NativeRemote)?;
        self.0.claim_local(&wire);
        Callback::from_value(codec::decode_owned(wire, &self.0)?)
    }
    fn sleep(&self, milliseconds: u64) -> LocalFuture<Result<()>> {
        let host = self.0.clone();
        let channel = self.1.clone();
        Box::pin(async move {
            if milliseconds > 86_400_000 {
                return Err(Error::InvalidOperation("计时超过24小时".into()));
            }
            let _channel = channel.lock().await;
            host.sleep(milliseconds).await.map_err(error::decode)
        })
    }
}
fn dispatch_callback(
    host: Host,
    value: Wire,
    handler: CallbackHandler,
) -> NativeFuture<NativeEffect> {
    Box::pin(async move {
        let value = codec::decode_owned(value, &host).map_err(error::encode)?;
        let effect = handler(host.call_context(), value)
            .await
            .map_err(error::encode)?;
        Ok(erase(effect, host))
    })
}
fn dispatch_native(
    host: Host,
    contract: Contract,
    handler: CallHandler,
    method: String,
    args: Vec<Wire>,
) -> NativeFuture<NativeEffect> {
    Box::pin(async move {
        dispatch(host, contract, handler, method, args)
            .await
            .map_err(error::encode)
    })
}
async fn dispatch(
    host: Host,
    contract: Contract,
    handler: CallHandler,
    method: String,
    args: Vec<Wire>,
) -> Result<NativeEffect> {
    let values = args
        .into_iter()
        .map(|v| codec::decode_owned(v, &host))
        .collect::<Result<Vec<_>>>()?;
    contract.check_arguments(&method, &values)?;
    let effect = handler(host.call_context(), method.clone(), values).await?;
    let effect = effect.map(|value| {
        contract.check_output(&method, &value)?;
        Ok(value)
    });
    Ok(erase(effect, host))
}
fn erase(effect: CallEffect<Value>, host: Host) -> NativeEffect {
    let mut encoding = codec::Encoding::default();
    let value = effect
        .value
        .and_then(|v| encoding.encode(v, host.domain()))
        .map_err(error::encode);
    if value.is_ok() {
        host.stage_exports(encoding.0);
    }
    let undo = effect.undo.map(|undo| {
        Box::new(move |cleanup: Host| {
            Box::pin(async move {
                undo(cleanup.call_context()).await.map_err(error::encode)?;
                Ok(Wire::Null)
            }) as crate::sdk::NativeFuture<Wire>
        }) as Inverse
    });
    NativeEffect { value, undo }
}
impl Module {
    /// 从同一Component声明导出模块工厂；create/describe不会初始化业务
    pub fn from_component<
        T: composition_compat::portable::assembly::PortableAssembly,
    >() -> Self {
        Self::from_shared(Rc::new(
            composition_compat::portable::factory::ComponentModule::new::<T>(),
        ))
    }
    /// 导出完整portable接口；无法支持的方法已在声明处拒绝，不筛除方法
    pub fn from_shared<T: PortableExport>(object: Rc<T>) -> Self {
        let handler: CallHandler = Rc::new(move |context, method, args| {
            object.clone().dispatch_shared(context, method, args)
        });
        let contract = T::contract();
        Self::new(contract.clone(), move |host, method, args| {
            dispatch_native(
                host,
                contract.clone(),
                handler.clone(),
                method,
                args,
            )
        })
    }
}
