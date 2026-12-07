//! 工具声明的唯一字段所有者，JSON存储与受管wire共享字段语义。
use crate::permission::Rule;
use composition_compat::{ComponentValue, Data, PortableValue};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// 工具能力类别，实际权限由外围实时签发。
#[derive(
    Clone,
    Debug,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    JsonSchema,
    ComponentValue,
    PortableValue,
)]
#[component_value(name = "agent.permission", version = 1)]
pub enum ToolCategory {
    /// 读取数据。
    Read,
    /// 写入数据。
    Write,
    /// 执行进程。
    Execute,
    /// 管理组件或业务状态。
    Manage,
}

/// 历史JSON字段及外围适配沿用的类别名称。
pub type Permission = ToolCategory;

/// 同名新注册无法满足旧代次的授权。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ToolSpec {
    /// 工具默认规则；求值由外围完成。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_policy: Option<Vec<Rule>>,
    /// 精确工具名。
    pub name: String,
    /// 模型可见说明。
    pub description: String,
    /// 输入Schema。
    pub input: Value,
    /// 输出Schema。
    pub output: Value,
    /// 进程内唯一注册代次。
    pub generation: u64,
    /// 能力类别。
    pub permission: ToolCategory,
    /// false使整批串行。
    #[serde(default = "default_parallel")]
    pub parallel: bool,
}
fn default_parallel() -> bool {
    true
}

/// Schema经纯数据树跨语言传递，JSON转换集中在此边界。
#[derive(Clone)]
enum JsonData {
    Json(Value),
    // Data阶段接受Bytes，JSON阶段在全部wire字段解码后才拒绝。
    Bytes,
}

impl JsonData {
    fn into_json(self) -> composition_compat::Result<Value> {
        match self {
            Self::Json(value) => Ok(value),
            Self::Bytes => Err(composition_compat::Error::ValueType(
                "JSON has no bytes type",
            )),
        }
    }
}

impl ComponentValue for JsonData {
    fn shape(
        types: &mut std::collections::BTreeMap<
            String,
            composition_compat::Shape,
        >,
    ) -> composition_compat::Shape {
        Data::shape(types)
    }

    fn into_value(
        self,
    ) -> composition_compat::Result<composition_compat::Value> {
        Data::json_into_value(self.into_json()?)
    }

    fn from_value(
        value: composition_compat::Value,
    ) -> composition_compat::Result<Self> {
        match Data::json_from_value(value) {
            Ok(value) => Ok(Self::Json(value)),
            Err(composition_compat::Error::ValueType(
                "JSON has no bytes type",
            )) => Ok(Self::Bytes),
            Err(error) => Err(error),
        }
    }
}
impl PortableValue for JsonData {}

/// 字段、类型名及Dynamic形状保持固定ToolSpec合同。
#[derive(Clone, ComponentValue, PortableValue)]
#[component_value(name = "agent.tool_spec", version = 2)]
struct WireSpec {
    default_policy: Option<Vec<Rule>>,
    name: String,
    description: String,
    input: JsonData,
    output: JsonData,
    generation: u64,
    permission: ToolCategory,
    parallel: bool,
}
impl ComponentValue for ToolSpec {
    fn shape(
        types: &mut std::collections::BTreeMap<
            String,
            composition_compat::Shape,
        >,
    ) -> composition_compat::Shape {
        WireSpec::shape(types)
    }
    fn into_value(
        self,
    ) -> composition_compat::Result<composition_compat::Value> {
        WireSpec {
            default_policy: self.default_policy,
            name: self.name,
            description: self.description,
            input: JsonData::Json(self.input),
            output: JsonData::Json(self.output),
            generation: self.generation,
            permission: self.permission,
            parallel: self.parallel,
        }
        .into_value()
    }
    fn from_value(
        value: composition_compat::Value,
    ) -> composition_compat::Result<Self> {
        let wire = WireSpec::from_value(value)?;
        Ok(Self {
            default_policy: wire.default_policy,
            name: wire.name,
            description: wire.description,
            input: wire.input.into_json()?,
            output: wire.output.into_json()?,
            generation: wire.generation,
            permission: wire.permission,
            parallel: wire.parallel,
        })
    }
}
impl PortableValue for ToolSpec {}

#[cfg(test)]
#[path = "spec_json_tests.rs"]
mod json_tests;
