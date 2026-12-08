//! 可序列化的语言无关契约；指纹来自规范化描述，不依赖 Rust TypeId
use crate::{Error, Result, Value};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

#[path = "contract_metrics.rs"]
mod metrics;

/// 成功校验只借用路径段；仅在错误边界分配完整地址
enum ValuePath<'a> {
    Root(&'a str),
    Field(&'a ValuePath<'a>, &'a str),
    Index(&'a ValuePath<'a>, usize),
}
impl std::fmt::Display for ValuePath<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Root(name) => f.write_str(name),
            Self::Field(parent, name) => write!(f, "{parent}.{name}"),
            Self::Index(parent, index) => write!(f, "{parent}[{index}]"),
        }
    }
}

const INTEGER_BITS: &[u8] = &[8, 16, 32, 64];
const FLOAT_BITS: &[u8] = &[32, 64];

/// 跨语言名义接口身份；根名称与非零主版本一起参与指纹
#[derive(
    Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(deny_unknown_fields)]
pub struct InterfaceId {
    /// 非空ASCII命名空间，允许字母数字及._-
    #[schemars(length(min = 1), regex(pattern = r"^[A-Za-z0-9._-]+$"))]
    pub namespace: String,
    /// 与命名空间使用相同字符规则的接口名
    #[schemars(length(min = 1), regex(pattern = r"^[A-Za-z0-9._-]+$"))]
    pub name: String,
    /// 非零协议主版本，独立于实现版本
    #[schemars(range(min = 1))]
    pub major: u32,
}
impl InterfaceId {
    /// 检查名称和版本，非法时返回InvalidContract
    pub fn validate(&self) -> Result<()> {
        let valid = |s: &str| {
            !s.is_empty()
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        };
        if !valid(&self.namespace) || !valid(&self.name) || self.major == 0 {
            return Err(Error::InvalidContract(
                "接口需要合法命名空间、名称及非零主版本".into(),
            ));
        }
        Ok(())
    }
    /// 生成namespace.name/vN目录键；调用者需先校验身份
    pub fn key(&self) -> String {
        format!("{}.{}/v{}", self.namespace, self.name, self.major)
    }
}
/// 严格协议形状；名义类型通过Ref指向Contract.types，递归值限制64层
#[derive(
    Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(tag = "kind", content = "value", deny_unknown_fields)]
#[schemars(transform = describe_shape_tags)]
pub enum Shape {
    /// 有限数值、有限深度的动态值，不跳过基础合法性检查
    Dynamic,
    /// 空值
    Null,
    /// 布尔值
    Bool,
    /// 有符号性与位宽均精确匹配的整数
    Integer {
        /// true使用有符号整数分支
        signed: bool,
        /// 只接受8、16、32、64
        #[schemars(extend("enum" = INTEGER_BITS))]
        bits: u8,
    },
    /// 有限浮点值
    Float {
        /// 只接受32或64，32位额外检查可表示范围
        #[schemars(extend("enum" = FLOAT_BITS))]
        bits: u8,
    },
    /// UTF-8字符串
    String,
    /// 不隐式编码为字符串的二进制数据
    Bytes,
    /// 同一元素形状的有序列表
    List(Box<Shape>),
    /// 字符串键到同一值形状的映射
    Map(Box<Shape>),
    /// 位置和长度均精确匹配的列表
    Tuple(Vec<Shape>),
    /// 字段集合精确匹配的结构记录
    Record(BTreeMap<String, Shape>),
    /// 分支名称到其负载形状的映射
    Variant(BTreeMap<String, Shape>),
    /// 名义类型引用，必须存在且不能构成纯别名环
    Ref(String),
    /// 显式委托的Endpoint能力
    Callable,
    /// 指定根接口的Object能力；类型化客户端还会核对完整指纹
    Object(InterfaceId),
}
// serde 的 kind/value 没有独立 Rust 字段；说明取自变体的 Rust 文档。
fn describe_shape_tags(schema: &mut schemars::Schema) {
    let Some(branches) = schema.get_mut("oneOf").and_then(|v| v.as_array_mut())
    else {
        return;
    };
    for branch in branches {
        let Some(description) = branch.get("description").cloned() else {
            continue;
        };
        for key in ["kind", "value"] {
            if let Some(field) = branch
                .get_mut("properties")
                .and_then(|v| v.get_mut(key))
                .and_then(|v| v.as_object_mut())
            {
                field.insert("description".into(), description.clone());
            }
        }
    }
}

/// 一个方法的外部参数顺序与返回形状，不含宿主注入参数
#[derive(
    Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(deny_unknown_fields)]
pub struct Method {
    /// 按位置排列的外部参数
    pub arguments: Vec<Shape>,
    /// 成功返回值形状
    pub output: Shape,
}
/// 可发现的完整接口描述；可变描述每次公开校验都重新验证类型图。
/// Ref 存在性、纯别名环、类型深度和非空方法名称由 Contract::validate 核对
#[derive(
    Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(deny_unknown_fields)]
pub struct Contract {
    /// 根名义接口身份
    pub interface: InterfaceId,
    /// 名义DTO及递归引用图
    pub types: BTreeMap<String, Shape>,
    /// 按wire名称索引的方法，不允许空集合或空名称
    #[schemars(extend("minProperties" = 1))]
    pub methods: BTreeMap<String, Method>,
}
impl Contract {
    fn check_dynamic(
        value: &Value,
        path: &ValuePath<'_>,
        depth: usize,
    ) -> Result<()> {
        metrics::visit();
        if depth > 64 {
            return Err(Error::InvalidValue {
                path: path.to_string(),
                expected: "动态值深度不超过64".into(),
            });
        }
        match value {
            Value::Float(v) if !v.is_finite() => {
                return Err(Error::ValueType("finite float"));
            }
            Value::List(v) => {
                for value in v {
                    Self::check_dynamic(value, path, depth + 1)?;
                }
            }
            Value::Map(v) | Value::Record { fields: v, .. } => {
                for value in v.values() {
                    Self::check_dynamic(value, path, depth + 1)?;
                }
            }
            Value::Variant { value, .. } => {
                Self::check_dynamic(value, path, depth + 1)?
            }
            _ => {}
        }
        Ok(())
    }
    /// 检查身份、引用、位宽、类型深度和纯别名环；失败返回InvalidContract
    pub fn validate(&self) -> Result<()> {
        self.interface.validate()?;
        if self.methods.is_empty() {
            return Err(Error::InvalidContract("接口没有方法".into()));
        }
        for (name, shape) in &self.types {
            if name.is_empty() {
                return Err(Error::InvalidContract("空类型名".into()));
            }
            self.validate_shape(shape, 0)?;
        }
        for (name, method) in &self.methods {
            if name.is_empty() {
                return Err(Error::InvalidContract("空方法名".into()));
            }
            for shape in &method.arguments {
                self.validate_shape(shape, 0)?;
            }
            self.validate_shape(&method.output, 0)?;
        }
        // 单纯的别名循环没有值构造路径，直接拒绝；容器递归由值的深度预算约束
        for name in self.types.keys() {
            let mut seen = std::collections::BTreeSet::new();
            let mut shape = &self.types[name];
            while let Shape::Ref(next) = shape {
                if !seen.insert(next) {
                    return Err(Error::InvalidContract("循环类型别名".into()));
                }
                shape = &self.types[next];
            }
        }
        Ok(())
    }
    fn validate_shape(&self, shape: &Shape, depth: usize) -> Result<()> {
        if depth > 64 {
            return Err(Error::InvalidContract("类型描述嵌套超过64层".into()));
        }
        match shape {
            Shape::Integer { bits, .. } if !INTEGER_BITS.contains(bits) => {
                return Err(Error::InvalidContract("不支持的整数位宽".into()));
            }
            Shape::Float { bits } if !FLOAT_BITS.contains(bits) => {
                return Err(Error::InvalidContract("不支持的浮点位宽".into()));
            }
            Shape::Ref(name) if !self.types.contains_key(name) => {
                return Err(Error::InvalidContract(format!(
                    "未知类型：{name}"
                )));
            }
            Shape::Object(id) => id.validate()?,
            Shape::List(s) | Shape::Map(s) => {
                self.validate_shape(s, depth + 1)?
            }
            Shape::Tuple(shapes) => {
                for s in shapes {
                    self.validate_shape(s, depth + 1)?;
                }
            }
            Shape::Record(fields) | Shape::Variant(fields) => {
                for (name, s) in fields {
                    if name.is_empty() {
                        return Err(Error::InvalidContract(
                            "空字段或分支名".into(),
                        ));
                    }
                    self.validate_shape(s, depth + 1)?;
                }
            }
            _ => {}
        }
        Ok(())
    }
    /// 完整校验后对排序序列化描述计算SHA-256；不包含对象或权限状态
    pub fn fingerprint(&self) -> Result<String> {
        self.validate()?;
        let bytes = serde_json::to_vec(self)
            .map_err(|e| Error::InvalidContract(e.to_string()))?;
        Ok(format!("{:x}", Sha256::digest(bytes)))
    }
    /// 重新验证描述并严格检查参数数量、字段和名义身份
    ///
    /// 未知方法返回UnknownMethod，值错误携带InvalidValue路径
    pub fn check_arguments(&self, name: &str, values: &[Value]) -> Result<()> {
        self.validate()?;
        self.check_arguments_validated(name, values)
    }
    pub(crate) fn check_arguments_validated(
        &self,
        name: &str,
        values: &[Value],
    ) -> Result<()> {
        let method = self
            .methods
            .get(name)
            .ok_or_else(|| Error::UnknownMethod(name.into()))?;
        if method.arguments.len() != values.len() {
            return Err(Error::InvalidValue {
                path: "arguments".into(),
                expected: format!("{}个参数", method.arguments.len()),
            });
        }
        for (index, (shape, value)) in
            method.arguments.iter().zip(values).enumerate()
        {
            self.check(
                shape,
                value,
                &ValuePath::Index(&ValuePath::Root("arguments"), index),
                0,
            )?;
        }
        Ok(())
    }
    /// 重新验证描述及返回值；获取资源后的错误仍须由调用方保留undo
    pub fn check_output(&self, name: &str, value: &Value) -> Result<()> {
        self.validate()?;
        self.check_output_validated(name, value)
    }
    pub(crate) fn check_output_validated(
        &self,
        name: &str,
        value: &Value,
    ) -> Result<()> {
        let method = self
            .methods
            .get(name)
            .ok_or_else(|| Error::UnknownMethod(name.into()))?;
        let sample = metrics::Sample::start();
        let result =
            self.check(&method.output, value, &ValuePath::Root("output"), 0);
        if let Some(sample) = sample {
            sample.finish(&self.interface, name);
        }
        result
    }
    fn check(
        &self,
        shape: &Shape,
        value: &Value,
        path: &ValuePath<'_>,
        depth: usize,
    ) -> Result<()> {
        let invalid = || Error::InvalidValue {
            // 只在错误路径格式化完整值地址。
            path: path.to_string(),
            expected: format!("{shape:?}"),
        };
        metrics::visit();
        if depth > 64 {
            return Err(invalid());
        }
        let matches = match (shape, value) {
            (Shape::Dynamic, _) => {
                Self::check_dynamic(value, path, depth)?;
                true
            }
            (Shape::Null, Value::Null)
            | (Shape::Bool, Value::Bool(_))
            | (Shape::String, Value::String(_))
            | (Shape::Bytes, Value::Bytes(_))
            | (Shape::Callable, Value::Handle(_)) => true,
            (Shape::Integer { signed: true, bits }, Value::Integer(v)) => {
                *bits == 64
                    || (*v >= -(1_i64 << (*bits - 1))
                        && *v < (1_i64 << (*bits - 1)))
            }
            (
                Shape::Integer {
                    signed: false,
                    bits,
                },
                Value::Unsigned(v),
            ) => *bits == 64 || *v < (1_u64 << *bits),
            (Shape::Float { bits }, Value::Float(v)) => {
                v.is_finite() && (*bits == 64 || (*v as f32).is_finite())
            }
            (Shape::List(s), Value::List(values)) => {
                for (i, v) in values.iter().enumerate() {
                    self.check(s, v, &ValuePath::Index(path, i), depth + 1)?;
                }
                true
            }
            (Shape::Tuple(shapes), Value::List(values))
                if shapes.len() == values.len() =>
            {
                for (i, (s, v)) in shapes.iter().zip(values).enumerate() {
                    self.check(s, v, &ValuePath::Index(path, i), depth + 1)?;
                }
                true
            }
            (Shape::Map(s), Value::Map(values)) => {
                for (k, v) in values {
                    self.check(s, v, &ValuePath::Field(path, k), depth + 1)?;
                }
                true
            }
            (Shape::Record(fields), Value::Map(values)) => {
                self.check_fields(fields, values, path, depth)?;
                true
            }
            (Shape::Ref(name), Value::Record { type_name, fields })
                if name == type_name =>
            {
                let Some(Shape::Record(expected)) = self.types.get(name) else {
                    return Err(invalid());
                };
                self.check_fields(expected, fields, path, depth)?;
                true
            }
            (
                Shape::Ref(name),
                Value::Variant {
                    type_name,
                    case,
                    value,
                },
            ) if name == type_name => {
                let Some(Shape::Variant(cases)) = self.types.get(name) else {
                    return Err(invalid());
                };
                let s = cases.get(case).ok_or_else(invalid)?;
                self.check(s, value, &ValuePath::Field(path, case), depth + 1)?;
                true
            }
            (Shape::Ref(_), Value::Record { .. } | Value::Variant { .. }) => {
                false
            }
            (Shape::Ref(name), v) => {
                self.check(
                    self.types.get(name).ok_or_else(invalid)?,
                    v,
                    path,
                    depth + 1,
                )?;
                true
            }
            (Shape::Variant(cases), Value::Variant { case, value, .. }) => {
                self.check(
                    cases.get(case).ok_or_else(invalid)?,
                    value,
                    &ValuePath::Field(path, case),
                    depth + 1,
                )?;
                true
            }
            (Shape::Object(expected), Value::Object(object)) => {
                &object.contract().interface == expected
            }
            (Shape::Object(expected), Value::Transport(cap)) => {
                cap.contract().is_some_and(|c| &c.interface == expected)
            }
            (Shape::Callable, Value::Transport(cap)) => {
                cap.contract().is_none()
            }
            _ => false,
        };
        if matches { Ok(()) } else { Err(invalid()) }
    }
    fn check_fields(
        &self,
        expected: &BTreeMap<String, Shape>,
        values: &crate::ValueMap,
        path: &ValuePath<'_>,
        depth: usize,
    ) -> Result<()> {
        if expected.len() != values.len() || expected.keys().ne(values.keys()) {
            return Err(Error::InvalidValue {
                path: path.to_string(),
                expected: "精确匹配字段集合".into(),
            });
        }
        // 两侧已精确核对有序键集合；同位借用避免每字段再次二分查找。
        for ((name, shape), (_, value)) in expected.iter().zip(values.iter()) {
            self.check(shape, value, &ValuePath::Field(path, name), depth + 1)?;
        }
        Ok(())
    }
}
