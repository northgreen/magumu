//! 已知对象保留完整指纹和Object Shape；回调保持显式能力方向
use super::{CallContext, CallEffect, PortableExport};
use crate::{
    ComponentValue, Contract, ContractDescriptor, Error, LocalFuture, Result,
    Shape, Value,
};
use std::{collections::BTreeMap, marker::PhantomData};

/// 本地Object或实例内外部能力，保留完整契约而不暴露实现
#[derive(Clone, Debug)]
pub struct ServiceObject {
    value: Value,
    descriptor: ContractDescriptor,
}
impl ServiceObject {
    /// 从已授予能力恢复，拒绝普通数据和无描述回调
    pub fn from_value(value: Value) -> Result<Self> {
        let descriptor = match &value {
            Value::Object(object) => object.descriptor(),
            Value::Transport(cap) => ContractDescriptor::new(
                cap.contract()
                    .cloned()
                    .ok_or(Error::ValueType("object capability"))?,
            )?,
            _ => return Err(Error::ValueType("object capability")),
        };
        Ok(Self { value, descriptor })
    }
    /// 借用冻结描述，不授予其他服务访问权限
    pub fn contract(&self) -> &Contract {
        self.descriptor.contract()
    }
    /// 冻结描述的完整指纹；不缓存owner、caller或实时权限检查。
    pub fn fingerprint(&self) -> &str {
        self.descriptor.fingerprint()
    }
    /// 转交原能力，不能更换其owner或传输实例
    pub fn into_value(self) -> Value {
        self.value
    }
    /// 调用前核对参数，输出严格校验仍由实际后端保留回执
    pub async fn invoke(
        &self,
        context: &CallContext,
        method: &str,
        args: Vec<Value>,
    ) -> Result<Value> {
        self.descriptor.check_arguments(method, &args)?;
        let output = context.invoke(self.value.clone(), method, args).await?;
        self.descriptor.check_output(method, &output)?;
        Ok(output)
    }
}
impl From<crate::Object> for ServiceObject {
    fn from(object: crate::Object) -> Self {
        Self {
            descriptor: object.descriptor(),
            value: Value::Object(object),
        }
    }
}
/// 可在两种部署中使用的类型化对象引用，不采用Dynamic形状
pub struct ServiceRef<T: PortableExport> {
    /// 持有原能力及代码租约
    pub object: ServiceObject,
    marker: PhantomData<fn() -> T>,
}
impl<T: PortableExport> Clone for ServiceRef<T> {
    fn clone(&self) -> Self {
        Self {
            object: self.object.clone(),
            marker: PhantomData,
        }
    }
}
impl<T: PortableExport> ServiceRef<T> {
    /// 对比完整指纹，不只比较方法名或Rust TypeId
    pub fn new(object: ServiceObject) -> Result<Self> {
        if object.fingerprint() != T::contract_fingerprint()?.as_ref() {
            return Err(Error::ContractMismatch("portable reference".into()));
        }
        Ok(Self {
            object,
            marker: PhantomData,
        })
    }
}
impl<T: PortableExport> ComponentValue for ServiceRef<T> {
    fn shape(_: &mut BTreeMap<String, Shape>) -> Shape {
        Shape::Object(T::interface_id())
    }
    fn into_value(self) -> Result<Value> {
        Ok(self.object.into_value())
    }
    fn from_value(value: Value) -> Result<Self> {
        Self::new(ServiceObject::from_value(value)?)
    }
}
/// 显式回调能力，克隆不重新签发授权
#[derive(Clone, Debug)]
pub struct Callback(Value);
impl ComponentValue for Callback {
    fn shape(_: &mut BTreeMap<String, Shape>) -> Shape {
        Shape::Callable
    }
    fn into_value(self) -> Result<Value> {
        Ok(self.0)
    }
    fn from_value(value: Value) -> Result<Self> {
        match &value {
            Value::Handle(_) => Ok(Self(value)),
            Value::Transport(cap) if cap.contract().is_none() => {
                Ok(Self(value))
            }
            _ => Err(Error::ValueType("callback capability")),
        }
    }
}
impl Callback {
    /// 在当前真实caller下调用，不采用回调创建者的资源上下文
    pub async fn call<T: ComponentValue, U: ComponentValue>(
        &self,
        context: &CallContext,
        input: T,
    ) -> Result<U> {
        U::from_value(
            context
                .invoke(self.0.clone(), "$call", vec![input.into_value()?])
                .await?,
        )
    }
    /// 发布受管回调；后端只登记处理器，不同步重入
    pub fn publish(
        context: &CallContext,
        handler: impl Fn(
            CallContext,
            Value,
        ) -> LocalFuture<Result<CallEffect<Value>>>
        + 'static,
    ) -> Result<Self> {
        context.callback(std::rc::Rc::new(handler))
    }
}
