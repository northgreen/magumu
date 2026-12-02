//! 统一权限规则：编译期校验，运行期只匹配类型化字段。
//! 状态保存在原 ApprovalPolicy 检查点；硬能力检查先于本模块。
pub mod commands;
mod domains;
mod matcher;
mod policy;
pub(crate) use policy::PolicyMatcher;
#[cfg(test)]
mod role_tests;
#[cfg(test)]
mod tests;
use crate::{Id, Permission};
use composition_compat::{ComponentValue, PortableValue};
pub use matcher::{CompiledRules, Decision, RuleMatch};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// 同一范围命中的拒绝优先；条件未命中继续外层范围。
#[derive(
    Clone,
    Debug,
    PartialEq,
    Serialize,
    Deserialize,
    JsonSchema,
    ComponentValue,
    composition_compat::PortableValue,
)]
#[serde(rename_all = "snake_case")]
#[component_value(name = "agent.permission_effect", version = 1)]
pub enum Effect {
    /// 直接允许，仍受角色和任务硬上限约束。
    Allow,
    /// 明确拒绝，YOLO及人工批准均不能覆盖。
    Deny,
    /// 条件命中时允许。
    ConditionalAllow,
    /// 条件命中时拒绝。
    ConditionalDeny,
}
/// 比较值保留 JSON 标量类型，null 用 Null 明确表示。
#[derive(
    Clone,
    Debug,
    PartialEq,
    Serialize,
    Deserialize,
    JsonSchema,
    ComponentValue,
    composition_compat::PortableValue,
)]
#[serde(tag = "type", content = "value", rename_all = "snake_case")]
#[serde(deny_unknown_fields)]
#[component_value(name = "agent.permission_scalar", version = 1)]
#[schemars(transform = describe_variants)]
pub enum Scalar {
    /// 显式空值，字段缺失另行匹配。
    Null,
    /// 布尔值。
    Boolean(bool),
    /// 精确有符号整数，包括大于浮点安全区的身份。
    Integer(i64),
    /// 精确无符号整数。
    Unsigned(u64),
    /// 有限数字，绝对值须小于2^53；大整数使用integer/unsigned。
    Number(f64),
    /// 字符串，最长8192字节。
    String(String),
}
/// 字段比较；regex仅对字符串生效，缺失和类型错误均返回未命中。
#[derive(
    Clone,
    Debug,
    PartialEq,
    Serialize,
    Deserialize,
    JsonSchema,
    ComponentValue,
    composition_compat::PortableValue,
)]
#[serde(tag = "op", content = "value", rename_all = "snake_case")]
#[serde(deny_unknown_fields)]
#[component_value(name = "agent.permission_test", version = 1)]
#[schemars(transform = describe_variants)]
pub enum FieldTest {
    /// 字段不存在；显式null不算缺失。
    Missing,
    /// 字段显式为null。
    Null,
    /// 类型化相等。
    Eq(Scalar),
    /// 最多64个类型化候选，任一相等即命中。
    Enum(Vec<Scalar>),
    /// 最多4096字节、编译内存各1MiB的字符串正则。
    Regex(String),
}
/// 一个字段条件；path逐段寻址，只访问对象键和十进制数组下标。
#[derive(
    Clone,
    Debug,
    PartialEq,
    Serialize,
    Deserialize,
    JsonSchema,
    ComponentValue,
    composition_compat::PortableValue,
)]
#[serde(deny_unknown_fields)]
#[component_value(name = "agent.permission_field", version = 1)]
pub struct Field {
    /// 例如["arguments","path"]；最多16段，每段至多128字节。
    pub path: Vec<String>,
    /// 比较前按工作区规范化路径并验证边界；默认false。
    /// 规则值应使用规范绝对路径，null和缺失保留原类型。
    #[serde(default)]
    pub normalize_path: bool,
    /// 比较方式及值；对象和数组不可作为eq/enum的隐式JSON字符串。
    pub test: FieldTest,
}
/// 条件组，all与any二选一；每组最多64项，禁止空组。
#[derive(
    Clone,
    Debug,
    PartialEq,
    Serialize,
    Deserialize,
    JsonSchema,
    ComponentValue,
    composition_compat::PortableValue,
)]
#[serde(tag = "kind", content = "fields", rename_all = "snake_case")]
#[serde(deny_unknown_fields)]
#[component_value(name = "agent.permission_condition", version = 1)]
#[schemars(transform = describe_variants)]
pub enum Condition {
    /// 所有字段命中。
    All(Vec<Field>),
    /// 任一字段命中。
    Any(Vec<Field>),
}
/// 可信用户、角色或工具默认规则，tool 使用精确名称。
#[derive(
    Clone,
    Debug,
    PartialEq,
    Serialize,
    Deserialize,
    JsonSchema,
    ComponentValue,
    composition_compat::PortableValue,
)]
#[serde(deny_unknown_fields)]
#[component_value(name = "agent.permission_rule", version = 1)]
pub struct Rule {
    /// 范围内唯一标识，最多128字节ASCII字母、数字、点、下划线或横线。
    #[schemars(
        length(min = 1, max = 128),
        regex(pattern = r"^[a-zA-Z0-9._-]+$")
    )]
    pub id: String,
    /// 精确工具名。
    #[schemars(length(min = 1, max = 128))]
    pub tool: String,
    /// 四种策略之一。
    pub effect: Effect,
    /// 条件策略必须有条件；直接策略必须省略或为null。
    #[serde(default)]
    pub condition: Option<Condition>,
}
/// 权限失败分类，展示和审计无需解析错误正文。
#[derive(
    Clone,
    Debug,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    ComponentValue,
    PortableValue,
)]
#[component_value(name = "agent.permission_denial_kind", version = 1)]
pub enum DenialKind {
    /// 角色、委派或任务能力上限。
    HardBoundary,
    /// 字段规则明确拒绝。
    FieldRule,
    /// 人工拒绝。
    Human,
    /// 已通过的临时批准在执行前被撤销。
    Stale,
    /// 工具注册代次已改变。
    Generation,
}
/// 拒绝来源只允许已定义作用域，避免任意文本混入审计。
#[derive(
    Clone,
    Debug,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    ComponentValue,
    PortableValue,
)]
#[serde(rename_all = "snake_case")]
#[component_value(name = "agent.permission_denial_source", version = 2)]
pub enum DenialSource {
    /// Agent状态规则。
    Agent,
    /// 工作区状态规则。
    Workspace,
    /// 当前角色或冻结任务上限的字段规则。
    Role,
    /// 用户启动配置。
    User,
    /// 工具默认规则。
    Tool,
    /// 硬能力边界。
    Hard,
    /// 人工拒绝。
    Human,
    /// 临时授权已改变。
    State,
    /// 工具代次。
    Generation,
}
impl DenialSource {
    /// 固定脱敏标签，与序列化来源一致。
    pub fn label(&self) -> &'static str {
        match self {
            Self::Agent => "agent",
            Self::Workspace => "workspace",
            Self::Role => "role",
            Self::User => "user",
            Self::Tool => "tool",
            Self::Hard => "hard",
            Self::Human => "human",
            Self::State => "state",
            Self::Generation => "generation",
        }
    }
}
impl From<&str> for DenialSource {
    fn from(source: &str) -> Self {
        match source {
            "agent" => Self::Agent,
            "workspace" => Self::Workspace,
            "role" => Self::Role,
            "user" => Self::User,
            "tool" => Self::Tool,
            "human" => Self::Human,
            "state" => Self::State,
            "generation" => Self::Generation,
            _ => Self::Hard,
        }
    }
}
/// 脱敏拒绝详情；绝不保存参数值、命令文本或密钥。
#[derive(
    Clone,
    Debug,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    ComponentValue,
    PortableValue,
)]
#[component_value(name = "agent.permission_denied", version = 1)]
pub struct PermissionDenied {
    /// 固定分类。
    pub kind: DenialKind,
    /// 权限状态修订号。
    pub revision: u64,
    /// 规则ID；硬边界和人工拒绝为空。
    pub rule: Option<String>,
    /// agent/user/tool/hard/human等固定来源。
    pub source: DenialSource,
}
impl PermissionDenied {
    pub(crate) fn error(kind: DenialKind, revision: u64) -> crate::Error {
        let source = match kind {
            DenialKind::Human => "human",
            DenialKind::Stale => "state",
            DenialKind::Generation => "generation",
            _ => "hard",
        };
        crate::Error::PermissionRejected(Self {
            kind,
            revision,
            rule: None,
            source: source.into(),
        })
    }
}
/// 每次权限检查的脱敏记录，包括默认允许和特殊管理工具。
#[derive(
    Clone,
    Debug,
    Serialize,
    Deserialize,
    ComponentValue,
    composition_compat::PortableValue,
)]
#[component_value(name = "agent.permission_audit", version = 1)]
pub struct Audit {
    /// 请求所属agent。
    pub agent: Id,
    /// 请求所属Run。
    pub run: Id,
    /// 调用标识。
    pub call: String,
    /// 规范工具名。
    pub tool: String,
    /// 实时能力类别。
    pub permission: Permission,
    /// 当次权限修订。
    pub revision: u64,
    /// allow/deny/ask。
    pub decision: String,
    /// agent/user/tool/default/legacy/yolo/human。
    pub source: String,
    /// 命中规则身份。
    pub rule: Option<String>,
}

/// 判别和载荷字段沿用所属变体文档，Schema无手写第二份模型。
fn describe_variants(schema: &mut schemars::Schema) {
    let Some(branches) = schema.get_mut("oneOf").and_then(|v| v.as_array_mut())
    else {
        return;
    };
    for branch in branches {
        let Some(description) = branch.get("description").cloned() else {
            continue;
        };
        if let Some(properties) =
            branch.get_mut("properties").and_then(|v| v.as_object_mut())
        {
            for property in properties.values_mut() {
                if let Some(property) = property.as_object_mut() {
                    property
                        .entry("description")
                        .or_insert_with(|| description.clone());
                }
            }
        }
    }
}
