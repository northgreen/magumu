//! 正式中立接口到ABI v2的完整适配，不使用纯数据方法筛选
mod codec;
pub(crate) mod error;
#[cfg(test)]
mod tests;
use crate::{
    Wire,
    sdk::{Host, Inverse, Module, NativeEffect},
};
use composition_compat::{
    ComponentValue, Contract, Error, LocalFuture, Result, Value,
    portable::{
        CallBackend, CallContext, CallEffect, CallHandler, Callback, CallbackHandler,
        PortableExport, ServiceObject,
    },
};
use std::rc::Rc;

impl Host {
    /// 为本次SDK调用构造中立上下文；不创建Tokio或Application
    pub fn call_context(&self) -> CallContext {
        CallContext::new(NativeBackend(
            self.clone(),
            Rc::new(tokio::sync::Mutex::new(())),
        ))
    }
}
#[derive(Clone)]
struct NativeBackend(Host, Rc<tokio::sync::Mutex<()>>);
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
            let capability = codec::encode(capability, host.domain())?;
            let args = arguments
                .into_iter()
                .map(|v| codec::encode(v, host.domain()))
                .collect::<Result<Vec<_>>>()?;
            // Host只有一个待恢复槽；中立客户端的并发调用非阻塞排队，
            // 不把SDK的busy限制泄漏成业务语义差异。Mutex不创建反应器
            let _channel = channel.lock().await;
            let output = match capability {
                capability @ (Wire::Host(_) | Wire::Guest(_)) => {
                    host.call(
                        0,
                        "$invoke_shared",
                        vec![capability, Wire::String(method), Wire::List(args)],
                    )
                    .await
                }
                _ => return Err(Error::ValueType("call capability")),
            }
            .map_err(error::decode)?;
            codec::decode(output, host.domain())
        })
    }
    fn publish(&self, contract: Contract, handler: CallHandler) -> Result<ServiceObject> {
        // TODO: 为未转交宿主且被放弃的guest目标增加可释放的本地租约，
        // 同时保持已转交对象和undo所需代码的保活，不能按请求结束批量forget
        let expected = contract.clone();
        let wire = self
            .0
            .object(contract, move |host, method, args| {
                let (handler, contract) = (handler.clone(), expected.clone());
                Box::pin(async move {
                    dispatch(host, contract, handler, method, args)
                        .await
                        .map_err(error::encode)
                })
            })
            .map_err(Error::NativeRemote)?;
        ServiceObject::from_value(codec::decode(wire, self.0.domain())?)
    }
    fn callback(&self, handler: CallbackHandler) -> Result<Callback> {
        let wire = self
            .0
            .callback(move |host, value| {
                let handler = handler.clone();
                Box::pin(async move {
                    let value = codec::decode(value, host.domain()).map_err(error::encode)?;
                    let effect = handler(host.call_context(), value)
                        .await
                        .map_err(error::encode)?;
                    Ok(erase(effect, host))
                })
            })
            .map_err(Error::NativeRemote)?;
        Callback::from_value(codec::decode(wire, self.0.domain())?)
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
async fn dispatch(
    host: Host,
    contract: Contract,
    handler: CallHandler,
    method: String,
    args: Vec<Wire>,
) -> Result<NativeEffect> {
    let values = args
        .into_iter()
        .map(|v| codec::decode(v, host.domain()))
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
    let value = effect
        .value
        .and_then(|v| codec::encode(v, host.domain()))
        .map_err(error::encode);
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
    pub fn from_component<T: composition_compat::portable::assembly::PortableAssembly>() -> Self {
        Self::from_shared(Rc::new(
            composition_compat::portable::factory::ComponentModule::new::<T>(),
        ))
    }
    /// 导出完整portable接口；无法支持的方法已在声明处拒绝，不筛除方法
    pub fn from_shared<T: PortableExport>(object: Rc<T>) -> Self {
        Self::new(T::contract(), move |host, method, args| {
            let object = object.clone();
            Box::pin(async move {
                let handler: CallHandler = Rc::new(move |context, method, args| {
                    object.clone().dispatch_shared(context, method, args)
                });
                dispatch(host, T::contract(), handler, method, args)
                    .await
                    .map_err(error::encode)
            })
        })
    }
}
