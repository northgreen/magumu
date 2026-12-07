//! 内核反射自身也使用有名义身份的结构值；不以JSON或Dynamic隐藏类型描述
use crate::*;
use std::collections::BTreeMap;

// 私有镜像只负责派生映射；公开领域类型保持原API与Serde外部格式。
macro_rules! record {
    ($dto:ident, $domain:ident, $name:literal, {$($field:ident: $ty:ty),* $(,)?}) => {
        record!($dto, $domain, $name, 2, {$($field: $ty),*});
    };
    ($dto:ident, $domain:ident, $name:literal, $version:literal,
        {$($field:ident: $ty:ty),* $(,)?}) => {
        #[derive(ComponentValue)]
        #[component_value(name = $name, version = $version)]
        struct $dto { $($field: $ty),* }
        impl ComponentValue for $domain {
            fn shape(types: &mut BTreeMap<String, Shape>) -> Shape {
                $dto::shape(types)
            }
            fn into_value(self) -> Result<Value> {
                $dto { $($field: self.$field),* }.into_value()
            }
            fn from_value(value: Value) -> Result<Self> {
                let value = normalize::<$dto>(value)?;
                let dto = $dto::from_value(value)?;
                Ok(Self { $($field: dto.$field),* })
            }
        }
    };
}
record!(IdentityDto, InterfaceId, "composition.interface_id", {
    namespace: String,
    name: String,
    major: u32,
});
record!(MethodDto, Method, "composition.method", {
    arguments: Vec<Shape>,
    output: Shape,
});
record!(ContractDto, Contract, "composition.contract", {
    interface: InterfaceId,
    types: BTreeMap<String, Shape>,
    methods: BTreeMap<String, Method>,
});
record!(DefinitionDto, Definition, "composition.definition", 3, {
    name: String,
    backend: String,
    source: String,
    inject: Vec<Requirement<String>>,
    provide: Vec<String>,
});

// 枚举分支按名称编码；tuple载荷使用派生协议的_0字段，不依赖内存布局。
#[derive(ComponentValue)]
#[component_value(name = "composition.shape", version = 2)]
enum ShapeDto {
    Dynamic,
    Null,
    Bool,
    Integer { signed: bool, bits: u8 },
    Float { bits: u8 },
    String,
    Bytes,
    List(Box<Shape>),
    Map(Box<Shape>),
    Tuple(Vec<Shape>),
    Record(BTreeMap<String, Shape>),
    Variant(BTreeMap<String, Shape>),
    Ref(String),
    Callable,
    Object(InterfaceId),
}

impl ComponentValue for Shape {
    fn shape(types: &mut BTreeMap<String, Shape>) -> Shape {
        ShapeDto::shape(types)
    }
    fn into_value(self) -> Result<Value> {
        check_shape_depth(&self, 0)?;
        let dto = match self {
            Self::Dynamic => ShapeDto::Dynamic,
            Self::Null => ShapeDto::Null,
            Self::Bool => ShapeDto::Bool,
            Self::Integer { signed, bits } => {
                ShapeDto::Integer { signed, bits }
            }
            Self::Float { bits } => ShapeDto::Float { bits },
            Self::String => ShapeDto::String,
            Self::Bytes => ShapeDto::Bytes,
            Self::List(v) => ShapeDto::List(v),
            Self::Map(v) => ShapeDto::Map(v),
            Self::Tuple(v) => ShapeDto::Tuple(v),
            Self::Record(v) => ShapeDto::Record(v),
            Self::Variant(v) => ShapeDto::Variant(v),
            Self::Ref(v) => ShapeDto::Ref(v),
            Self::Callable => ShapeDto::Callable,
            Self::Object(v) => ShapeDto::Object(v),
        };
        dto.into_value()
    }
    fn from_value(value: Value) -> Result<Self> {
        let dto = ShapeDto::from_value(normalize::<ShapeDto>(value)?)?;
        Ok(match dto {
            ShapeDto::Dynamic => Self::Dynamic,
            ShapeDto::Null => Self::Null,
            ShapeDto::Bool => Self::Bool,
            ShapeDto::Integer { signed, bits } => {
                Self::Integer { signed, bits }
            }
            ShapeDto::Float { bits } => Self::Float { bits },
            ShapeDto::String => Self::String,
            ShapeDto::Bytes => Self::Bytes,
            ShapeDto::List(v) => Self::List(v),
            ShapeDto::Map(v) => Self::Map(v),
            ShapeDto::Tuple(v) => Self::Tuple(v),
            ShapeDto::Record(v) => Self::Record(v),
            ShapeDto::Variant(v) => Self::Variant(v),
            ShapeDto::Ref(v) => Self::Ref(v),
            ShapeDto::Callable => Self::Callable,
            ShapeDto::Object(v) => Self::Object(v),
        })
    }
}

fn check_shape_depth(shape: &Shape, depth: usize) -> Result<()> {
    if depth > 64 {
        return Err(Error::InvalidContract("类型描述嵌套超过64层".into()));
    }
    match shape {
        Shape::List(v) | Shape::Map(v) => check_shape_depth(v, depth + 1)?,
        Shape::Tuple(values) => {
            for value in values {
                check_shape_depth(value, depth + 1)?;
            }
        }
        Shape::Record(values) | Shape::Variant(values) => {
            for value in values.values() {
                check_shape_depth(value, depth + 1)?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// 接受普通table的Record投影，但仍按固定Shape检查每个字段与名义身份。
/// 先有界检查再递归解码，防止深层输入在派生解码器中耗尽栈。
fn normalize<T: ComponentValue>(value: Value) -> Result<Value> {
    let mut types = BTreeMap::new();
    let output = T::shape(&mut types);
    let descriptor = Contract {
        interface: InterfaceId {
            namespace: "composition".into(),
            name: "reflection".into(),
            major: 2,
        },
        types,
        methods: BTreeMap::from([(
            "value".into(),
            Method {
                arguments: vec![],
                output: output.clone(),
            },
        )]),
    };
    descriptor.check_output("value", &value)?;
    Ok(nominalize(value, &output, &descriptor.types))
}

fn nominalize(
    value: Value,
    shape: &Shape,
    types: &BTreeMap<String, Shape>,
) -> Value {
    match (value, shape) {
        (Value::Map(fields), Shape::Ref(name))
            if matches!(types.get(name), Some(Shape::Record(_))) =>
        {
            let Value::Map(fields) =
                nominalize(Value::Map(fields), &types[name], types)
            else {
                unreachable!()
            };
            Value::Record {
                type_name: name.clone(),
                fields,
            }
        }
        (Value::Record { type_name, fields }, Shape::Ref(name)) => {
            let Value::Map(fields) =
                nominalize(Value::Map(fields), &types[name], types)
            else {
                unreachable!()
            };
            Value::Record { type_name, fields }
        }
        (
            Value::Variant {
                type_name,
                case,
                value,
            },
            Shape::Ref(name),
        ) => {
            let Shape::Variant(cases) = &types[name] else {
                unreachable!()
            };
            let value = nominalize(*value, &cases[&case], types);
            Value::Variant {
                type_name,
                case,
                value: Box::new(value),
            }
        }
        (Value::Map(fields), Shape::Record(expected)) => Value::Map(
            fields
                .into_iter()
                .map(|(k, v)| {
                    let v = nominalize(v, &expected[&k], types);
                    (k, v)
                })
                .collect(),
        ),
        (Value::Map(fields), Shape::Map(item)) => Value::Map(
            fields
                .into_iter()
                .map(|(k, v)| (k, nominalize(v, item, types)))
                .collect(),
        ),
        (Value::List(values), Shape::List(item)) => Value::List(
            values
                .into_iter()
                .map(|v| nominalize(v, item, types))
                .collect(),
        ),
        (value, _) => value,
    }
}
