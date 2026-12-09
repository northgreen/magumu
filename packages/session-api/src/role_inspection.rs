//! 同一 Actor 修订上的角色声明、有效值和合成来源。
use crate::{Id, Role};
use composition_compat::{ComponentValue, Data, PortableValue};
use serde::{Deserialize, Serialize};

/// 角色列表范围；Current 保留可下钻的祖先条目。
#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    ComponentValue,
    PortableValue,
)]
#[component_value(name = "agent.role_inspection_mode", version = 1)]
pub enum RoleInspectionMode {
    /// 仅以当前角色作为列表入口。
    #[default]
    Current,
    /// 全部运行角色及内置 Object。
    All,
}

/// 可信用户的只读角色查询。
#[derive(Clone, Debug, ComponentValue, PortableValue)]
#[component_value(name = "agent.role_inspection_request", version = 1)]
pub struct RoleInspectionRequest {
    /// 查询主体。
    pub agent: Id,
    /// 展示范围。
    pub mode: RoleInspectionMode,
}

/// 声明字段的存在状态；空集合和 false 保持原值。
#[derive(Clone, Debug, ComponentValue, PortableValue)]
#[component_value(name = "agent.role_declaration_field", version = 1)]
pub struct RoleDeclarationField {
    /// 字段名。
    pub field: String,
    /// None 表示本层未填写。
    pub value: Option<Data>,
}

/// 字段或集合成员的最终来源。
#[derive(Clone, Debug, ComponentValue, PortableValue)]
#[component_value(name = "agent.role_field_source", version = 1)]
pub struct RoleFieldSource {
    /// 字段名。
    pub field: String,
    /// 集合成员身份；权限使用 Rule.id。
    pub item: Option<String>,
    /// 提供有效值的角色名。
    pub role: String,
    /// builtin、declaration 或 replace_default。
    pub kind: String,
}

/// 合成步骤，保留清空和停用等已发生的操作。
#[derive(Clone, Debug, ComponentValue, PortableValue)]
#[component_value(name = "agent.role_field_change", version = 1)]
pub struct RoleFieldChange {
    /// 操作所在字段。
    pub field: String,
    /// 集合成员身份；整字段操作为 None。
    pub item: Option<String>,
    /// 操作声明所属角色。
    pub role: String,
    /// reset、set、add、override、clear 或 disable。
    pub operation: String,
}

/// 单个角色的完整只读视图。
#[derive(Clone, Debug, ComponentValue, PortableValue)]
#[component_value(name = "agent.inspected_role", version = 1)]
pub struct InspectedRole {
    /// 稳定角色身份。
    pub name: String,
    /// Object 为 None；replace 仍保留父图。
    pub parent: Option<String>,
    /// 从 Object 到自身的身份链。
    pub lineage: Vec<String>,
    /// 内置合成声明标志。
    pub builtin: bool,
    /// merge、replace 或 builtin。
    pub mode: String,
    /// 各字段的本层声明存在状态。
    pub declaration: Vec<RoleDeclarationField>,
    /// 当前内存中的有效角色，包含已加载提示词正文。
    pub effective: Role,
    /// 当前有效字段和成员来源。
    pub sources: Vec<RoleFieldSource>,
    /// 从根到自身的合成操作。
    pub changes: Vec<RoleFieldChange>,
}

/// 一次 Actor 读取产生的冻结角色报告。
#[derive(Clone, Debug, ComponentValue, PortableValue)]
#[component_value(name = "agent.role_inspection", version = 1)]
pub struct RoleInspection {
    /// 查询主体。
    pub agent: Id,
    /// 状态序号。
    pub revision: u64,
    /// 主体会话。
    pub session: Id,
    /// 当前角色身份。
    pub current_role: String,
    /// 查询范围。
    pub mode: RoleInspectionMode,
    /// 列表入口身份；Current 只有当前角色。
    pub roots: Vec<String>,
    /// 全部可导航条目；Current 包含当前角色及祖先。
    pub roles: Vec<InspectedRole>,
}
