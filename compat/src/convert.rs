//! Rust 值到动态协议的通用转换；宏只描述业务结构，不依赖目标语言
use crate::{
    Contract, Effect, Error, GuestContext, LocalExecutor, LocalUndo, Object,
    Result, Shape, Value,
};
use std::{collections::BTreeMap, rc::Rc};

/// 组件协议值的有所有权转换，不通过 JSON 中转
///
/// 对外 DTO 可显式声明稳定名义身份，wire 名为 `demo.request/v1`：
/// ```
/// use composition_compat::ComponentValue;
/// #[derive(ComponentValue)]
/// #[component_value(name = "demo.request", version = 1)]
/// struct Request { sequence: u64 }
/// ```
/// 重复和非法选项在派生时拒绝：
/// ```compile_fail
/// use composition_compat::ComponentValue;
/// #[derive(ComponentValue)]
/// #[component_value(name = "demo.request", version = 1, version = 2)]
/// struct Request;
/// ```
/// ```compile_fail
/// use composition_compat::ComponentValue;
/// #[derive(ComponentValue)]
/// #[component_value(name = "demo.request", version = 0)]
/// struct Request;
/// ```
/// ```compile_fail
/// use composition_compat::ComponentValue;
/// #[derive(ComponentValue)]
/// struct Request {
///     #[component_value(name = "field", version = 1)]
///     value: u64,
/// }
/// ```
pub trait ComponentValue: Sized {
    /// 将所需名义类型登记到types并返回根Shape；递归实现须先占位
    fn shape(types: &mut BTreeMap<String, Shape>) -> Shape;
    /// 消费Rust值生成协议值；非法数值或嵌套转换错误原样返回
    fn into_value(self) -> Result<Value>;
    /// 消费协议值，严格检查分支、字段及范围，不隐式经JSON降级
    fn from_value(value: Value) -> Result<Self>;
}
/// 可导出的对象协议；代码owner、调用者记账和完整契约相互独立
pub trait ExportObject: Sized + 'static {
    /// 对象引用的Shape只需要身份；生成实现不递归展开整个对象契约
    fn interface_id() -> crate::InterfaceId {
        Self::contract().interface
    }
    /// 不包含GuestContext注入或本地TypedEffect的方法子集，供可移植边界使用
    fn portable_contract() -> Contract;
    /// 分派可移植纯数据方法；不支持方法或参数转换失败返回错误
    fn dispatch_portable(
        &self,
        method: String,
        arguments: Vec<Value>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Value>> + '_>>;
    /// 注入真实调用者并返回保留清理责任的Effect；不跨await持本地借用
    fn dispatch(
        &self,
        context: GuestContext,
        method: String,
        arguments: Vec<Value>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Effect>> + '_>>;
    /// 完整版本化方法和DTO描述；仅描述类型，不包含对象或授权状态
    fn contract() -> Contract;
    /// 仅共享不可变描述，不能共享对象或调用者的授权上下文。
    fn contract_descriptor() -> Result<crate::ContractDescriptor> {
        crate::ContractDescriptor::new(Self::contract())
    }
    /// 为动态根身份冻结完整描述；不能借用默认根身份的指纹
    fn contract_descriptor_at(
        interface: crate::InterfaceId,
    ) -> Result<crate::ContractDescriptor> {
        crate::ContractDescriptor::new(Self::contract_at(interface))
    }
    /// 固定接口可复用描述指纹；运行时身份仍须单独计算完整契约指纹
    fn contract_fingerprint() -> Result<std::borrow::Cow<'static, str>> {
        Self::contract().fingerprint().map(std::borrow::Cow::Owned)
    }
    /// 在本地执行器导出并绑定代码owner；非法描述或关闭执行器返回错误
    fn export(
        self: Rc<Self>,
        executor: &LocalExecutor,
        owner: GuestContext,
    ) -> Result<Object>;
    /// 固定方法集合可使用运行时服务身份，不放宽任何方法或参数约束
    fn contract_at(interface: crate::InterfaceId) -> Contract {
        let mut contract = Self::contract();
        contract.interface = interface;
        contract
    }
    /// 对象代码归原所有者；业务资源仍通过实际调用者上下文记账
    fn export_owned(
        self: Rc<Self>,
        executor: &LocalExecutor,
        owner: composition_core::ActivationOwner,
        interface: crate::InterfaceId,
    ) -> Result<Object> {
        Object::export_descriptor(
            executor,
            owner,
            Self::contract_descriptor_at(interface)?,
            move |context, method, args| {
                let instance = self.clone();
                Box::pin(async move {
                    instance.dispatch(context, method, args).await
                })
            },
        )
    }
}
/// 仅用于契约本身明确声明Dynamic的边界；不将已知对象接口自动降级为Dynamic
impl ComponentValue for Value {
    fn shape(_: &mut BTreeMap<String, Shape>) -> Shape {
        Shape::Dynamic
    }
    fn into_value(self) -> Result<Value> {
        Ok(self)
    }
    fn from_value(value: Value) -> Result<Self> {
        Ok(value)
    }
}
/// 类型化 Rust 对象引用，与动态 Object 共享同一身份和调用路径
pub struct ObjectRef<T: ExportObject> {
    /// 共享同一对象及授权链，不重新签发能力
    pub object: Object,
    marker: std::marker::PhantomData<fn() -> T>,
}
impl<T: ExportObject> Clone for ObjectRef<T> {
    fn clone(&self) -> Self {
        Self {
            object: self.object.clone(),
            marker: std::marker::PhantomData,
        }
    }
}
impl<T: ExportObject> ObjectRef<T> {
    /// 核对完整契约指纹后包装，否则返回ContractMismatch
    pub fn new(object: Object) -> Result<Self> {
        if object.fingerprint() != T::contract_fingerprint()?.as_ref() {
            return Err(Error::ContractMismatch("object reference".into()));
        }
        Ok(Self {
            object,
            marker: std::marker::PhantomData,
        })
    }
}
impl<T: ExportObject> ComponentValue for ObjectRef<T> {
    fn shape(_: &mut BTreeMap<String, Shape>) -> Shape {
        Shape::Object(T::interface_id())
    }
    fn into_value(self) -> Result<Value> {
        Ok(Value::Object(self.object))
    }
    fn from_value(value: Value) -> Result<Self> {
        let Value::Object(object) = value else {
            return Err(Error::ValueType("object"));
        };
        Self::new(object)
    }
}
impl ComponentValue for crate::Endpoint {
    fn shape(_: &mut BTreeMap<String, Shape>) -> Shape {
        Shape::Callable
    }
    fn into_value(self) -> Result<Value> {
        Ok(Value::Handle(self))
    }
    fn from_value(value: Value) -> Result<Self> {
        let Value::Handle(endpoint) = value else {
            return Err(Error::ValueType("callable"));
        };
        Ok(endpoint)
    }
}
/// 有副作用的方法通过该类型返回逆操作；转换失败不丢弃清理责任
pub struct TypedEffect<T> {
    /// 方法结果或转换前错误，不能与释放责任分离
    pub value: Result<T>,
    /// 已成功获取资源的本地逆操作
    pub undo: Option<LocalUndo>,
}
impl<T: ComponentValue> TypedEffect<T> {
    /// 不含副作用的类型化结果
    pub fn read(value: T) -> Self {
        Self {
            value: Ok(value),
            undo: None,
        }
    }
    /// 绑定结果与一次性释放责任
    pub fn new(value: T, undo: LocalUndo) -> Self {
        Self {
            value: Ok(value),
            undo: Some(undo),
        }
    }
    /// 转换结果为Value，转换失败也保留原undo供内核登记
    pub fn erase(self) -> Effect {
        Effect {
            value: self.value.and_then(ComponentValue::into_value),
            undo: self.undo,
        }
    }
}
macro_rules! scalar {
    ($ty:ty,$shape:expr,$variant:ident) => {
        impl ComponentValue for $ty {
            fn shape(_: &mut BTreeMap<String, Shape>) -> Shape {
                $shape
            }
            fn into_value(self) -> Result<Value> {
                Ok(Value::$variant(self.into()))
            }
            fn from_value(value: Value) -> Result<Self> {
                match value {
                    Value::$variant(v) => Self::try_from(v)
                        .map_err(|_| Error::ValueType(stringify!($ty))),
                    _ => Err(Error::ValueType(stringify!($ty))),
                }
            }
        }
    };
}
scalar!(
    i8,
    Shape::Integer {
        signed: true,
        bits: 8
    },
    Integer
);
scalar!(
    i16,
    Shape::Integer {
        signed: true,
        bits: 16
    },
    Integer
);
scalar!(
    i32,
    Shape::Integer {
        signed: true,
        bits: 32
    },
    Integer
);
scalar!(
    i64,
    Shape::Integer {
        signed: true,
        bits: 64
    },
    Integer
);
scalar!(
    u8,
    Shape::Integer {
        signed: false,
        bits: 8
    },
    Unsigned
);
scalar!(
    u16,
    Shape::Integer {
        signed: false,
        bits: 16
    },
    Unsigned
);
scalar!(
    u32,
    Shape::Integer {
        signed: false,
        bits: 32
    },
    Unsigned
);
scalar!(
    u64,
    Shape::Integer {
        signed: false,
        bits: 64
    },
    Unsigned
);
scalar!(bool, Shape::Bool, Bool);
scalar!(String, Shape::String, String);
impl ComponentValue for f64 {
    fn shape(_: &mut BTreeMap<String, Shape>) -> Shape {
        Shape::Float { bits: 64 }
    }
    fn into_value(self) -> Result<Value> {
        if !self.is_finite() {
            return Err(Error::ValueType("finite f64"));
        }
        Ok(Value::Float(self))
    }
    fn from_value(value: Value) -> Result<Self> {
        match value {
            Value::Float(v) if v.is_finite() => Ok(v),
            _ => Err(Error::ValueType("finite f64")),
        }
    }
}
impl ComponentValue for f32 {
    fn shape(_: &mut BTreeMap<String, Shape>) -> Shape {
        Shape::Float { bits: 32 }
    }
    fn into_value(self) -> Result<Value> {
        (self as f64).into_value()
    }
    fn from_value(value: Value) -> Result<Self> {
        let v = f64::from_value(value)?;
        if !(v as f32).is_finite() {
            return Err(Error::ValueType("finite f32"));
        }
        Ok(v as f32)
    }
}
impl<T: ComponentValue, E: ComponentValue> ComponentValue
    for std::result::Result<T, E>
{
    fn shape(types: &mut BTreeMap<String, Shape>) -> Shape {
        Shape::Variant(BTreeMap::from([
            ("ok".into(), T::shape(types)),
            ("error".into(), E::shape(types)),
        ]))
    }
    fn into_value(self) -> Result<Value> {
        let (case, value) = match self {
            Ok(v) => ("ok", v.into_value()?),
            Err(v) => ("error", v.into_value()?),
        };
        Ok(Value::Variant {
            type_name: "Result".into(),
            case: case.into(),
            value: Box::new(value),
        })
    }
    fn from_value(value: Value) -> Result<Self> {
        match value {
            Value::Variant {
                type_name,
                case,
                value,
            } if type_name == "Result" => match case.as_str() {
                "ok" => Ok(Ok(T::from_value(*value)?)),
                "error" => Ok(Err(E::from_value(*value)?)),
                _ => Err(Error::ValueType("Result case")),
            },
            _ => Err(Error::ValueType("Result")),
        }
    }
}
impl<A: ComponentValue, B: ComponentValue> ComponentValue for (A, B) {
    fn shape(types: &mut BTreeMap<String, Shape>) -> Shape {
        Shape::Tuple(vec![A::shape(types), B::shape(types)])
    }
    fn into_value(self) -> Result<Value> {
        Ok(Value::List(vec![
            self.0.into_value()?,
            self.1.into_value()?,
        ]))
    }
    fn from_value(value: Value) -> Result<Self> {
        let Value::List(v) = value else {
            return Err(Error::ValueType("tuple"));
        };
        let mut v = v.into_iter();
        let a = A::from_value(v.next().ok_or(Error::ValueType("tuple"))?)?;
        let b = B::from_value(v.next().ok_or(Error::ValueType("tuple"))?)?;
        if v.next().is_some() {
            return Err(Error::ValueType("tuple arity"));
        }
        Ok((a, b))
    }
}
impl ComponentValue for () {
    fn shape(_: &mut BTreeMap<String, Shape>) -> Shape {
        Shape::Null
    }
    fn into_value(self) -> Result<Value> {
        Ok(Value::Null)
    }
    fn from_value(value: Value) -> Result<Self> {
        if matches!(value, Value::Null) {
            Ok(())
        } else {
            Err(Error::ValueType("null"))
        }
    }
}
impl<T: ComponentValue> ComponentValue for Vec<T> {
    fn shape(types: &mut BTreeMap<String, Shape>) -> Shape {
        Shape::List(Box::new(T::shape(types)))
    }
    fn into_value(self) -> Result<Value> {
        // 输入长度已知；fallible collect 的下界为零，会为单元素列表
        // 预留四个大型 Value 槽位，并让批次转换反复扩容。
        let mut values = Vec::with_capacity(self.len());
        for value in self {
            values.push(value.into_value()?);
        }
        Ok(Value::List(values))
    }
    fn from_value(value: Value) -> Result<Self> {
        let Value::List(values) = value else {
            return Err(Error::ValueType("list"));
        };
        let mut decoded = Vec::with_capacity(values.len());
        for value in values {
            decoded.push(T::from_value(value)?);
        }
        Ok(decoded)
    }
}
impl<T: ComponentValue> ComponentValue for BTreeMap<String, T> {
    fn shape(types: &mut BTreeMap<String, Shape>) -> Shape {
        Shape::Map(Box::new(T::shape(types)))
    }
    fn into_value(self) -> Result<Value> {
        Ok(Value::Map(
            self.into_iter()
                .map(|(k, v)| Ok((k, v.into_value()?)))
                .collect::<Result<_>>()?,
        ))
    }
    fn from_value(value: Value) -> Result<Self> {
        let Value::Map(values) = value else {
            return Err(Error::ValueType("map"));
        };
        values
            .into_iter()
            .map(|(k, v)| Ok((k, T::from_value(v)?)))
            .collect()
    }
}
impl<T: ComponentValue> ComponentValue for Option<T> {
    fn shape(types: &mut BTreeMap<String, Shape>) -> Shape {
        Shape::Variant(BTreeMap::from([
            ("none".into(), Shape::Null),
            ("some".into(), T::shape(types)),
        ]))
    }
    fn into_value(self) -> Result<Value> {
        Ok(match self {
            None => Value::Variant {
                type_name: "Option".into(),
                case: "none".into(),
                value: Box::new(Value::Null),
            },
            Some(v) => Value::Variant {
                type_name: "Option".into(),
                case: "some".into(),
                value: Box::new(v.into_value()?),
            },
        })
    }
    fn from_value(value: Value) -> Result<Self> {
        match value {
            Value::Variant {
                type_name,
                case,
                value,
            } if type_name == "Option" && case == "some" => {
                Ok(Some(T::from_value(*value)?))
            }
            Value::Variant {
                type_name,
                case,
                value,
            } if type_name == "Option"
                && case == "none"
                && matches!(*value, Value::Null) =>
            {
                Ok(None)
            }
            _ => Err(Error::ValueType("Option")),
        }
    }
}
impl<T: ComponentValue> ComponentValue for Box<T> {
    fn shape(types: &mut BTreeMap<String, Shape>) -> Shape {
        T::shape(types)
    }
    fn into_value(self) -> Result<Value> {
        (*self).into_value()
    }
    fn from_value(value: Value) -> Result<Self> {
        Ok(Box::new(T::from_value(value)?))
    }
}
