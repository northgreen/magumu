//! 语言协议v2的数据载荷；固定字段不经JSON，开放选项不携带能力
use crate::*;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Default, Serialize, Deserialize, ComponentValue)]
#[serde(deny_unknown_fields)]
#[component_value(name = "composition.language.limits", version = 2)]
pub struct Limits {
    pub instructions: Option<u64>,
    pub wall_time_ms: Option<u64>,
    pub memory_bytes: Option<usize>,
    #[serde(default)]
    pub restricted_globals: bool,
    #[serde(default)]
    pub no_stdout: bool,
}
/// 后端明确声明支持的限制；未知能力分支在解码时拒绝
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, ComponentValue)]
#[component_value(name = "composition.language.capability", version = 2)]
pub enum Capability {
    Instructions,
    WallTime,
    Memory,
    RestrictedGlobals,
    NoStdout,
}
impl Limits {
    pub fn tool() -> Self {
        Self {
            instructions: Some(2_000_000),
            wall_time_ms: Some(2000),
            memory_bytes: Some(16 * 1024 * 1024),
            restricted_globals: true,
            no_stdout: true,
        }
    }
    pub fn validate(&self) -> Result<()> {
        if self.instructions == Some(0)
            || self.wall_time_ms.is_some_and(|v| v == 0 || v > 86_400_000)
            || self.memory_bytes.is_some_and(|v| v < 1024)
        {
            return Err(Error::InvalidDefinition("语言执行限制无效".into()));
        }
        Ok(())
    }
    pub fn required(&self) -> BTreeSet<Capability> {
        [
            (Capability::Instructions, self.instructions.is_some()),
            (Capability::WallTime, self.wall_time_ms.is_some()),
            (Capability::Memory, self.memory_bytes.is_some()),
            (Capability::RestrictedGlobals, self.restricted_globals),
            (Capability::NoStdout, self.no_stdout),
        ]
        .into_iter()
        .filter(|(_, on)| *on)
        .map(|(capability, _)| capability)
        .collect()
    }
}
/// 选项只能描述数据，不允许对象、回调和外部名义类型引用
#[derive(Clone, Debug, ComponentValue)]
#[component_value(name = "composition.language.options_schema", version = 2)]
pub enum OptionsSchema {
    Dynamic,
    Null,
    Bool,
    String,
    Bytes,
    Integer { signed: bool, bits: u8 },
    Float { bits: u8 },
    List(Box<OptionsSchema>),
    Map(Box<OptionsSchema>),
    Tuple(Vec<OptionsSchema>),
    Record(BTreeMap<String, OptionsSchema>),
}
impl OptionsSchema {
    /// 映射到既有有界契约校验器，不再实现第二套数据验证
    fn shape(&self, depth: usize) -> Result<Shape> {
        if depth > 64 {
            return Err(Error::InvalidDefinition("语言选项Schema嵌套过深".into()));
        }
        Ok(match self {
            Self::Dynamic => Shape::Dynamic,
            Self::Null => Shape::Null,
            Self::Bool => Shape::Bool,
            Self::String => Shape::String,
            Self::Bytes => Shape::Bytes,
            Self::Integer { signed, bits } => Shape::Integer {
                signed: *signed,
                bits: *bits,
            },
            Self::Float { bits } => Shape::Float { bits: *bits },
            Self::List(value) => Shape::List(Box::new(value.shape(depth + 1)?)),
            Self::Map(value) => Shape::Map(Box::new(value.shape(depth + 1)?)),
            Self::Tuple(values) => Shape::Tuple(
                values
                    .iter()
                    .map(|v| v.shape(depth + 1))
                    .collect::<Result<_>>()?,
            ),
            Self::Record(values) => Shape::Record(
                values
                    .iter()
                    .map(|(k, v)| Ok((k.clone(), v.shape(depth + 1)?)))
                    .collect::<Result<_>>()?,
            ),
        })
    }
}
#[derive(Clone, Debug, ComponentValue)]
#[component_value(name = "composition.language.description", version = 2)]
pub struct Description {
    pub name: String,
    pub limits: BTreeSet<Capability>,
    pub options: OptionsSchema,
}
impl Description {
    pub fn validate(&self) -> Result<()> {
        if self.name.is_empty()
            || self.name.len() > 100
            || !self
                .name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        {
            return Err(Error::InvalidDefinition("语言描述身份无效".into()));
        }
        self.schema()?.validate()
    }
    fn schema(&self) -> Result<Contract> {
        Ok(Contract {
            interface: super::identity(&self.name, 2),
            types: BTreeMap::new(),
            methods: BTreeMap::from([(
                "options".into(),
                Method {
                    arguments: vec![self.options.shape(0)?],
                    output: Shape::Null,
                },
            )]),
        })
    }
    pub fn check(&self, request: &Prepare) -> Result<()> {
        request.validate()?;
        if !request.limits.required().is_subset(&self.limits) {
            return Err(Error::InvalidDefinition(
                "语言后端不支持宿主要求的执行限制".into(),
            ));
        }
        self.validate()?;
        self.schema()?
            .check_arguments("options", &[request.options.clone().into_value()?])
    }
}
#[derive(Clone, Debug, ComponentValue)]
#[component_value(name = "composition.language.prepare", version = 2)]
pub struct Prepare {
    pub name: String,
    pub source: String,
    pub options: Data,
    pub limits: Limits,
}
impl Prepare {
    pub fn validate(&self) -> Result<()> {
        self.limits.validate()?;
        if self.name.is_empty()
            || self.name.len() > 256
            || self.source.len() > 2 * 1024 * 1024
            || !matches!(self.options, Data::Map(_))
        {
            return Err(Error::InvalidDefinition("无效语言源码、名称或选项".into()));
        }
        self.options.clone().into_value()?;
        Ok(())
    }
}
/// 内核是显式委托能力，只有这一字段允许能力值；选项始终走Data边界
#[derive(ComponentValue)]
#[component_value(name = "composition.language.instantiate", version = 2)]
pub struct Instantiate {
    pub kernel: Value,
    /// 实例输入独立于Prepare.options；不得把实例数据混入语言执行选项
    pub inputs: Value,
}
