//! 可序列化的语言无关契约；指纹来自规范化描述，不依赖 Rust TypeId
use crate::{Error, Result, Value};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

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

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InterfaceId {
    pub namespace: String,
    pub name: String,
    pub major: u32,
}
impl InterfaceId {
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
    pub fn key(&self) -> String {
        format!("{}.{}/v{}", self.namespace, self.name, self.major)
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", deny_unknown_fields)]
pub enum Shape {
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
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Method {
    pub arguments: Vec<Shape>,
    pub output: Shape,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Contract {
    pub interface: InterfaceId,
    pub types: BTreeMap<String, Shape>,
    pub methods: BTreeMap<String, Method>,
}
impl Contract {
    fn check_dynamic(value: &Value, path: &ValuePath<'_>, depth: usize) -> Result<()> {
        if depth > 64 {
            return Err(Error::InvalidValue {
                path: path.to_string(),
                expected: "动态值深度不超过64".into(),
            });
        }
        match value {
            Value::Float(v) if !v.is_finite() => return Err(Error::ValueType("finite float")),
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
            Value::Variant { value, .. } => Self::check_dynamic(value, path, depth + 1)?,
            _ => {}
        }
        Ok(())
    }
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
            Shape::Integer { bits, .. } if ![8, 16, 32, 64].contains(bits) => {
                return Err(Error::InvalidContract("不支持的整数位宽".into()));
            }
            Shape::Float { bits } if ![32, 64].contains(bits) => {
                return Err(Error::InvalidContract("不支持的浮点位宽".into()));
            }
            Shape::Ref(name) if !self.types.contains_key(name) => {
                return Err(Error::InvalidContract(format!("未知类型：{name}")));
            }
            Shape::Object(id) => id.validate()?,
            Shape::List(s) | Shape::Map(s) => self.validate_shape(s, depth + 1)?,
            Shape::Tuple(shapes) => {
                for s in shapes {
                    self.validate_shape(s, depth + 1)?;
                }
            }
            Shape::Record(fields) | Shape::Variant(fields) => {
                for (name, s) in fields {
                    if name.is_empty() {
                        return Err(Error::InvalidContract("空字段或分支名".into()));
                    }
                    self.validate_shape(s, depth + 1)?;
                }
            }
            _ => {}
        }
        Ok(())
    }
    pub fn fingerprint(&self) -> Result<String> {
        self.validate()?;
        let bytes = serde_json::to_vec(self).map_err(|e| Error::InvalidContract(e.to_string()))?;
        Ok(format!("{:x}", Sha256::digest(bytes)))
    }
    pub fn check_arguments(&self, name: &str, values: &[Value]) -> Result<()> {
        self.validate()?;
        self.check_arguments_validated(name, values)
    }
    pub(crate) fn check_arguments_validated(&self, name: &str, values: &[Value]) -> Result<()> {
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
        for (index, (shape, value)) in method.arguments.iter().zip(values).enumerate() {
            self.check(
                shape,
                value,
                &ValuePath::Index(&ValuePath::Root("arguments"), index),
                0,
            )?;
        }
        Ok(())
    }
    pub fn check_output(&self, name: &str, value: &Value) -> Result<()> {
        self.validate()?;
        self.check_output_validated(name, value)
    }
    pub(crate) fn check_output_validated(&self, name: &str, value: &Value) -> Result<()> {
        let method = self
            .methods
            .get(name)
            .ok_or_else(|| Error::UnknownMethod(name.into()))?;
        self.check(&method.output, value, &ValuePath::Root("output"), 0)
    }
    fn check(
        &self,
        shape: &Shape,
        value: &Value,
        path: &ValuePath<'_>,
        depth: usize,
    ) -> Result<()> {
        let invalid = || Error::InvalidValue {
            path: path.to_string(),
            expected: format!("{shape:?}"),
        };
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
                *bits == 64 || (*v >= -(1_i64 << (*bits - 1)) && *v < (1_i64 << (*bits - 1)))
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
            (Shape::Tuple(shapes), Value::List(values)) if shapes.len() == values.len() => {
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
            (Shape::Ref(name), Value::Record { type_name, fields }) if name == type_name => {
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
            (Shape::Ref(_), Value::Record { .. } | Value::Variant { .. }) => false,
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
        for (name, shape) in expected {
            self.check(
                shape,
                &values[name],
                &ValuePath::Field(path, name),
                depth + 1,
            )?;
        }
        Ok(())
    }
}
