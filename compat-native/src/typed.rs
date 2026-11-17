//! 原生模块的类型化适配：业务只定义类型和方法，能力仍按稳定协议委托
use crate::{
    Capability, Wire,
    sdk::{Host, Inverse, Module, NativeEffect, NativeFuture},
};
use composition_compat::{ComponentValue, Contract, Shape};
use std::{collections::BTreeMap, rc::Rc};
pub type NativeResult<T> = std::result::Result<T, String>;
pub trait NativeValue: Sized {
    fn shape(types: &mut BTreeMap<String, Shape>) -> Shape;
    fn from_wire(value: Wire) -> NativeResult<Self>;
    fn into_wire(self) -> NativeResult<Wire>;
}
impl<T: ComponentValue> NativeValue for T {
    fn shape(types: &mut BTreeMap<String, Shape>) -> Shape {
        T::shape(types)
    }
    fn from_wire(value: Wire) -> NativeResult<Self> {
        crate::portable::decode(value)
            .and_then(T::from_value)
            .map_err(|e| e.to_string())
    }
    fn into_wire(self) -> NativeResult<Wire> {
        self.into_value()
            .and_then(crate::portable::encode)
            .map_err(|e| e.to_string())
    }
}
#[derive(Clone)]
pub struct Callback(Capability);
impl NativeValue for Callback {
    fn shape(_: &mut BTreeMap<String, Shape>) -> Shape {
        Shape::Callable
    }
    fn from_wire(value: Wire) -> NativeResult<Self> {
        match value {
            Wire::Host(cap) if cap.contract.is_none() => Ok(Self(cap)),
            _ => Err("需要已委托回调能力".into()),
        }
    }
    fn into_wire(self) -> NativeResult<Wire> {
        Ok(Wire::Host(self.0))
    }
}
impl Callback {
    pub async fn call<T: NativeValue, U: NativeValue>(
        &self,
        host: &Host,
        value: T,
    ) -> NativeResult<U> {
        U::from_wire(
            host.call(self.0.id, "$call", vec![value.into_wire()?])
                .await?,
        )
    }
    pub async fn release(self, host: &Host) -> NativeResult<()> {
        host.release(self.0.id).await
    }
}
#[derive(Clone)]
pub struct RemoteObject(Capability);
pub struct PublishedCallback(Wire);
pub struct PublishedObject(Wire);
impl NativeValue for PublishedCallback {
    fn shape(_: &mut BTreeMap<String, Shape>) -> Shape {
        Shape::Callable
    }
    fn from_wire(value: Wire) -> NativeResult<Self> {
        match &value {
            Wire::Guest(cap) if cap.contract.is_none() => Ok(Self(value)),
            _ => Err("需要原生回调".into()),
        }
    }
    fn into_wire(self) -> NativeResult<Wire> {
        Ok(self.0)
    }
}
impl NativeValue for PublishedObject {
    fn shape(_: &mut BTreeMap<String, Shape>) -> Shape {
        Shape::Dynamic
    }
    fn from_wire(value: Wire) -> NativeResult<Self> {
        match &value {
            Wire::Guest(cap) if cap.contract.is_some() => Ok(Self(value)),
            _ => Err("需要原生对象".into()),
        }
    }
    fn into_wire(self) -> NativeResult<Wire> {
        Ok(self.0)
    }
}
impl Host {
    pub fn publish_typed_callback<T: NativeValue + 'static, U: NativeValue + 'static>(
        &self,
        handler: impl Fn(Host, T) -> NativeFuture<U> + 'static,
    ) -> NativeResult<PublishedCallback> {
        let handler = Rc::new(handler);
        self.publish_callback(move |host, value| {
            let handler = handler.clone();
            Box::pin(async move {
                let output = handler(host, T::from_wire(value)?).await?;
                Ok(NativeEffect::read(output.into_wire()?))
            })
        })
    }
    pub fn publish<T: NativeExport>(&self, value: Rc<T>) -> NativeResult<PublishedObject> {
        PublishedObject::from_wire(
            self.object(T::native_contract(), move |host, method, args| {
                value.clone().native_dispatch(host, method, args)
            })?,
        )
    }
    pub fn publish_callback(
        &self,
        handler: impl Fn(Host, Wire) -> NativeFuture<NativeEffect> + 'static,
    ) -> NativeResult<PublishedCallback> {
        PublishedCallback::from_wire(self.callback(handler)?)
    }
}
impl NativeValue for RemoteObject {
    fn shape(_: &mut BTreeMap<String, Shape>) -> Shape {
        Shape::Dynamic
    }
    fn from_wire(value: Wire) -> NativeResult<Self> {
        match value {
            Wire::Host(cap) if cap.contract.is_some() => Ok(Self(cap)),
            _ => Err("需要已委托对象能力".into()),
        }
    }
    fn into_wire(self) -> NativeResult<Wire> {
        Ok(Wire::Host(self.0))
    }
}
impl RemoteObject {
    pub fn contract(&self) -> &Contract {
        self.0.contract.as_ref().expect("validated object")
    }
    pub async fn invoke<T: NativeValue>(
        &self,
        host: &Host,
        method: &str,
        args: Vec<Wire>,
    ) -> NativeResult<T> {
        T::from_wire(host.call(self.0.id, method, args).await?)
    }
}
pub struct EffectValue<T> {
    pub value: NativeResult<T>,
    pub undo: Option<Inverse>,
}
impl<T: NativeValue> EffectValue<T> {
    pub fn new(value: T, undo: Inverse) -> Self {
        Self {
            value: Ok(value),
            undo: Some(undo),
        }
    }
    pub fn erase(self) -> NativeEffect {
        NativeEffect {
            value: self.value.and_then(NativeValue::into_wire),
            undo: self.undo,
        }
    }
}
pub trait NativeExport: 'static {
    fn native_contract() -> Contract;
    fn native_dispatch(
        self: Rc<Self>,
        host: Host,
        method: String,
        args: Vec<Wire>,
    ) -> NativeFuture<NativeEffect>;
}
impl Module {
    pub fn from_native<T: NativeExport>(object: Rc<T>) -> Self {
        Self::new(T::native_contract(), move |host, method, args| {
            object.clone().native_dispatch(host, method, args)
        })
    }
}
