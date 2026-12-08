//! 原生模块的类型化适配：业务只定义类型和方法，能力仍按稳定协议委托
use crate::{
    Capability, Wire,
    sdk::{Host, Inverse, Module, NativeEffect, NativeFuture},
};
use composition_compat::{ComponentValue, Contract, Shape};
use std::{collections::BTreeMap, rc::Rc};
/// 模块侧错误文本；宿主收到后映射为 NativeRemote，不跨 ABI 传 Rust 错误对象
pub type NativeResult<T> = std::result::Result<T, String>;
/// 类型与 Wire 的双向转换；能力类型单独检查委托方向及契约
pub trait NativeValue: Sized {
    /// 返回参数/结果形状，并将引用到的具名类型写入 types
    fn shape(types: &mut BTreeMap<String, Shape>) -> Shape;
    /// 消费接收值；类型、能力方向或名义身份不匹配时返回错误
    fn from_wire(value: Wire) -> NativeResult<Self>;
    /// 消费本地值并编码；失败不能让调用方丢弃已产生的逆操作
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
/// 宿主委托给模块的回调 ID；克隆不会生成新能力，release 会撤销原 ID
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
    /// 在给定 Host 调用作用域内等待回调，传播宿主或输入/输出转换错误
    ///
    /// 同一 Host 不能同时等待两个宿主调用；调用期间不持有本地 RefCell 借用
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
    /// 请求宿主撤销此 ID；其他克隆不因此获得独立租约，之后调用将失败
    pub async fn release(self, host: &Host) -> NativeResult<()> {
        host.release(self.0.id).await
    }
}
/// 宿主委托的自描述对象；ID 仅在所属模块实例内有意义
#[derive(Clone)]
pub struct RemoteObject(Capability);
/// 模块发布的回调；保持 Wire 的 Guest 方向，供宿主建立代码租约
pub struct PublishedCallback(Wire);
/// 模块发布的自描述对象；契约与 Guest ID 一起传给宿主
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
    /// 发布只读类型化回调；参数/结果转换失败返回错误，不产生逆操作
    ///
    /// handler 及捕获由模块对象表持有，直到 Release、forget_guest 或实例销毁
    pub fn publish_typed_callback<
        T: NativeValue + 'static,
        U: NativeValue + 'static,
    >(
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
    /// 发布对象的类型化分派；契约无效返回错误，value 随对象表条目保留
    pub fn publish<T: NativeExport>(
        &self,
        value: Rc<T>,
    ) -> NativeResult<PublishedObject> {
        PublishedObject::from_wire(self.object(
            T::native_contract(),
            move |host, method, args| {
                value.clone().native_dispatch(host, method, args)
            },
        )?)
    }
    /// 发布可产生 NativeEffect 的回调，保留业务结果失败时的逆操作回执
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
    /// 借用接收时已检查存在的对象契约，不触发远端调用
    pub fn contract(&self) -> &Contract {
        self.0.contract.as_ref().expect("validated object")
    }
    /// 等待指定方法，传播宿主错误和结果转换错误；参数按 Wire 原样委托
    pub async fn invoke<T: NativeValue>(
        &self,
        host: &Host,
        method: &str,
        args: Vec<Wire>,
    ) -> NativeResult<T> {
        T::from_wire(host.call(self.0.id, method, args).await?)
    }
}
/// 同时携带结果与逆操作，保证结果转换失败不会抹去已产生副作用的清理责任
pub struct EffectValue<T> {
    /// 业务或转换结果；Err 仍可附带 undo
    pub value: NativeResult<T>,
    /// 一次性清理函数，模块 SDK 会登记为宿主可消费的回执
    pub undo: Option<Inverse>,
}
impl<T: NativeValue> EffectValue<T> {
    /// 为成功值绑定逆操作；实际登记发生在 SDK 完成轮询时
    pub fn new(value: T, undo: Inverse) -> Self {
        Self {
            value: Ok(value),
            undo: Some(undo),
        }
    }
    /// 擦除结果类型；即使编码失败也将原 undo 移入返回的 NativeEffect
    pub fn erase(self) -> NativeEffect {
        NativeEffect {
            value: self.value.and_then(NativeValue::into_wire),
            undo: self.undo,
        }
    }
}
/// 原生对象的契约与分派接口，通常由 native_interface 宏生成
pub trait NativeExport: 'static {
    /// 返回公开契约；须与分派接收的参数及返回类型一致
    fn native_contract() -> Contract;
    /// 消费一次 Rc 克隆并创建非阻塞本地调用，错误及逆操作按 NativeEffect 返回
    ///
    /// host 属于本次请求；不要在另一个未结束的请求中复用其等待通道
    fn native_dispatch(
        self: Rc<Self>,
        host: Host,
        method: String,
        args: Vec<Wire>,
    ) -> NativeFuture<NativeEffect>;
}
impl Module {
    /// 以类型化对象装配根 target=0；对象及派生能力均由该 Module 管理
    pub fn from_native<T: NativeExport>(object: Rc<T>) -> Self {
        Self::new(T::native_contract(), move |host, method, args| {
            object.clone().native_dispatch(host, method, args)
        })
    }
}
