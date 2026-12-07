//! 语言协议v2的数据载荷；固定字段不经JSON，开放选项不携带能力
use crate::*;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// 宿主要求的执行限制；后端必须显式声明支持，不能静默忽略
#[derive(
    Clone,
    Debug,
    Default,
    Serialize,
    Deserialize,
    ComponentValue,
    schemars::JsonSchema,
)]
#[serde(deny_unknown_fields)]
#[component_value(name = "composition.language.limits", version = 2)]
pub struct Limits {
    /// 最大指令数，Some(0)非法
    #[schemars(range(min = 1))]
    pub instructions: Option<u64>,
    /// 最大墙钟毫秒，范围为1到86_400_000
    #[schemars(range(min = 1, max = MAX_WALL_TIME_MS))]
    pub wall_time_ms: Option<u64>,
    /// 最大解释器内存，显式值至少1024字节
    #[schemars(range(min = MIN_MEMORY_BYTES))]
    pub memory_bytes: Option<usize>,
    /// 要求隔离危险全局能力
    #[serde(default)]
    pub restricted_globals: bool,
    /// 要求禁用直接标准输出
    #[serde(default)]
    pub no_stdout: bool,
}
/// 后端明确声明支持的限制；未知能力分支在解码时拒绝
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, ComponentValue)]
#[component_value(name = "composition.language.capability", version = 2)]
pub enum Capability {
    /// 指令预算
    Instructions,
    /// 墙钟预算
    WallTime,
    /// 内存预算
    Memory,
    /// 全局环境限制
    RestrictedGlobals,
    /// 标准输出限制
    NoStdout,
}
const MAX_WALL_TIME_MS: u64 = 86_400_000;
const MIN_MEMORY_BYTES: usize = 1024;

impl Limits {
    /// 工具执行预设：200万指令、2秒、16MiB、受限全局且禁用stdout
    pub fn tool() -> Self {
        Self {
            instructions: Some(2_000_000),
            wall_time_ms: Some(2000),
            memory_bytes: Some(16 * 1024 * 1024),
            restricted_globals: true,
            no_stdout: true,
        }
    }
    /// 检查数值边界，非法限制返回InvalidDefinition
    pub fn validate(&self) -> Result<()> {
        if self.instructions == Some(0)
            || self
                .wall_time_ms
                .is_some_and(|v| v == 0 || v > MAX_WALL_TIME_MS)
            || self.memory_bytes.is_some_and(|v| v < MIN_MEMORY_BYTES)
        {
            return Err(Error::InvalidDefinition("语言执行限制无效".into()));
        }
        Ok(())
    }
    /// 只枚举启用的限制能力，供后端支持集合做包含检查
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
    /// 开放纯数据，仍受Data深度和有限数值边界约束
    Dynamic,
    /// 空值
    Null,
    /// 布尔值
    Bool,
    /// UTF-8文本
    String,
    /// 原始字节
    Bytes,
    /// 有符号性和位宽明确的整数
    Integer {
        /// 是否使用有符号整数分支
        signed: bool,
        /// 8、16、32或64
        bits: u8,
    },
    /// 有限浮点值
    Float {
        /// 32或64
        bits: u8,
    },
    /// 同形元素列表
    List(Box<OptionsSchema>),
    /// 字符串键的同形映射
    Map(Box<OptionsSchema>),
    /// 固定长度和位置的列表
    Tuple(Vec<OptionsSchema>),
    /// 字段集合精确匹配的记录
    Record(BTreeMap<String, OptionsSchema>),
}
impl OptionsSchema {
    /// 映射到既有有界契约校验器，不再实现第二套数据验证
    fn shape(&self, depth: usize) -> Result<Shape> {
        if depth > 64 {
            return Err(Error::InvalidDefinition(
                "语言选项Schema嵌套过深".into(),
            ));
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
/// 后端自述的开放名称、限制能力与选项Schema
#[derive(Clone, Debug, ComponentValue)]
#[component_value(name = "composition.language.description", version = 2)]
pub struct Description {
    /// 最长100字节的ASCII后端名称
    pub name: String,
    /// 后端实际能够实施的限制，必须覆盖请求全部限制
    pub limits: BTreeSet<Capability>,
    /// 仅用于编译选项，不描述实例inputs
    pub options: OptionsSchema,
}
impl Description {
    /// 检查后端名称与Schema，复用完整Contract形状验证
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
    /// 同时检查请求、限制支持集合和选项值；不编译或实例化代码
    pub fn check(&self, request: &Prepare) -> Result<()> {
        request.validate()?;
        if !request.limits.required().is_subset(&self.limits) {
            return Err(Error::InvalidDefinition(
                "语言后端不支持宿主要求的执行限制".into(),
            ));
        }
        self.validate()?;
        self.schema()?.check_arguments(
            "options",
            &[request.options.clone().into_value()?],
        )
    }
}
/// 准备编译工厂的请求，不包含业务实例能力
#[derive(Clone, Debug, ComponentValue)]
#[component_value(name = "composition.language.prepare", version = 2)]
pub struct Prepare {
    /// 非空且不超过256字节的组件名称
    pub name: String,
    /// 最多2MiB源码
    pub source: String,
    /// 必须是Map根的有界纯数据选项
    pub options: Data,
    /// 编译及执行要求的明确限制
    pub limits: Limits,
}
impl Prepare {
    /// 检查大小、选项根节点、Data合法性和限制，错误为InvalidDefinition等
    pub fn validate(&self) -> Result<()> {
        self.limits.validate()?;
        if self.name.is_empty()
            || self.name.len() > 256
            || self.source.len() > 2 * 1024 * 1024
            || !matches!(self.options, Data::Map(_))
        {
            return Err(Error::InvalidDefinition(
                "无效语言源码、名称或选项".into(),
            ));
        }
        self.options.clone().into_value()?;
        Ok(())
    }
}
/// 内核是显式委托能力，只有这一字段允许能力值；选项始终走Data边界
#[derive(ComponentValue)]
#[component_value(name = "composition.language.instantiate", version = 2)]
pub struct Instantiate {
    /// 显式委托的受管Kernel对象，不含全局Runtime控制权
    pub kernel: Value,
    /// 实例输入独立于Prepare.options；不得把实例数据混入语言执行选项
    pub inputs: Value,
}
