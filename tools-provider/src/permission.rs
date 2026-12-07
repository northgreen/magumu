//! 权限规则数据；规则编译、求值和权限权威由外围持有。
use composition_compat::{ComponentValue, PortableValue};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// 条件匹配结果对应的策略。
#[derive(
    Clone,
    Debug,
    PartialEq,
    Serialize,
    Deserialize,
    JsonSchema,
    ComponentValue,
    PortableValue,
)]
#[serde(rename_all = "snake_case")]
#[component_value(name = "agent.permission_effect", version = 1)]
pub enum Effect {
    /// 允许，仍受外围硬能力上限约束。
    Allow,
    /// 明确拒绝。
    Deny,
    /// 条件命中时允许。
    ConditionalAllow,
    /// 条件命中时拒绝。
    ConditionalDeny,
}

/// 精确保留标量种类，避免把大整数降为浮点。
#[derive(
    Clone,
    Debug,
    PartialEq,
    Serialize,
    Deserialize,
    JsonSchema,
    ComponentValue,
    PortableValue,
)]
#[serde(tag = "type", content = "value", rename_all = "snake_case")]
#[serde(deny_unknown_fields)]
#[component_value(name = "agent.permission_scalar", version = 1)]
#[schemars(transform = describe_variants)]
pub enum Scalar {
    /// 显式空值。
    Null,
    /// 布尔值。
    Boolean(bool),
    /// 有符号整数。
    Integer(i64),
    /// 无符号整数。
    Unsigned(u64),
    /// 有限浮点，绝对值须小于2^53。
    Number(f64),
    /// 最长8192字节文本。
    String(String),
}

/// 字段比较声明；编译限额由外围校验。
#[derive(
    Clone,
    Debug,
    PartialEq,
    Serialize,
    Deserialize,
    JsonSchema,
    ComponentValue,
    PortableValue,
)]
#[serde(tag = "op", content = "value", rename_all = "snake_case")]
#[serde(deny_unknown_fields)]
#[component_value(name = "agent.permission_test", version = 1)]
#[schemars(transform = describe_variants)]
pub enum FieldTest {
    /// 字段缺失，区别于显式null。
    Missing,
    /// 字段显式null。
    Null,
    /// 类型化相等。
    Eq(Scalar),
    /// 至多64个候选。
    Enum(Vec<Scalar>),
    /// 最长4096字节正则。
    Regex(String),
}

/// 逐段寻址的字段条件。
#[derive(
    Clone,
    Debug,
    PartialEq,
    Serialize,
    Deserialize,
    JsonSchema,
    ComponentValue,
    PortableValue,
)]
#[serde(deny_unknown_fields)]
#[component_value(name = "agent.permission_field", version = 1)]
pub struct Field {
    /// 至多16段，每段至多128字节。
    pub path: Vec<String>,
    /// 比较前沿工作区权威规范化路径。
    #[serde(default)]
    pub normalize_path: bool,
    /// 字段比较方式。
    pub test: FieldTest,
}

/// 每组至多64项，空组由外围编译边缘拒绝。
#[derive(
    Clone,
    Debug,
    PartialEq,
    Serialize,
    Deserialize,
    JsonSchema,
    ComponentValue,
    PortableValue,
)]
#[serde(tag = "kind", content = "fields", rename_all = "snake_case")]
#[serde(deny_unknown_fields)]
#[component_value(name = "agent.permission_condition", version = 1)]
#[schemars(transform = describe_variants)]
pub enum Condition {
    /// 全部字段命中。
    All(Vec<Field>),
    /// 至少一个字段命中。
    Any(Vec<Field>),
}

/// 可信用户、角色或工具默认规则；工具名精确匹配。
#[derive(
    Clone,
    Debug,
    PartialEq,
    Serialize,
    Deserialize,
    JsonSchema,
    ComponentValue,
    PortableValue,
)]
#[serde(deny_unknown_fields)]
#[component_value(name = "agent.permission_rule", version = 1)]
pub struct Rule {
    /// 范围内唯一标识。
    #[schemars(
        length(min = 1, max = 128),
        regex(pattern = r"^[a-zA-Z0-9._-]+$")
    )]
    pub id: String,
    /// 精确工具名。
    #[schemars(length(min = 1, max = 128))]
    pub tool: String,
    /// 策略效果。
    pub effect: Effect,
    /// 条件策略必须携带条件。
    #[serde(default)]
    pub condition: Option<Condition>,
}

/// 从变体文档投影判别字段和载荷描述。
fn describe_variants(schema: &mut schemars::Schema) {
    let Some(branches) = schema.get_mut("oneOf").and_then(|v| v.as_array_mut())
    else {
        return;
    };
    for branch in branches {
        let Some(description) = branch.get("description").cloned() else {
            continue;
        };
        let Some(properties) =
            branch.get_mut("properties").and_then(|v| v.as_object_mut())
        else {
            continue;
        };
        for property in properties.values_mut() {
            if let Some(property) = property.as_object_mut() {
                property
                    .entry("description")
                    .or_insert_with(|| description.clone());
            }
        }
    }
}
