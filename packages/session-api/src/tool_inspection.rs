//! 可信用户的只读工具目录与权限策略投影。
use crate::{Id, Permission, ToolSpec, capability, permission};
use composition_compat::{ComponentValue, PortableValue};
use serde::{Deserialize, Serialize};

/// 工具列表的展示范围。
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
#[component_value(name = "agent.tool_inspection_mode", version = 1)]
pub enum ToolInspectionMode {
    /// 当前 Agent 实际模型工具目录。
    #[default]
    Enabled,
    /// 应用已注册工具和运行侧特殊工具。
    All,
}

/// 独立于模型上下文准备的工具查询。
#[derive(Clone, Debug, ComponentValue, PortableValue)]
#[component_value(name = "agent.tool_inspection_request", version = 1)]
pub struct ToolInspectionRequest {
    /// 当前目标 Agent。
    pub agent: Id,
    /// 默认使用 Enabled。
    pub mode: ToolInspectionMode,
}

/// 参数级策略求值状态。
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
#[component_value(name = "agent.tool_argument_policy", version = 1)]
pub enum ArgumentPolicyStatus {
    /// 本查询仅展示声明，执行时按真实参数求值。
    NotEvaluated,
}

/// 工具声明、真实启用状态和角色选择来源。
#[derive(Clone, Debug, ComponentValue, PortableValue)]
#[component_value(name = "agent.inspected_tool", version = 1)]
pub struct InspectedTool {
    /// 完整说明、输入输出 Schema、权限要求及默认策略。
    pub spec: ToolSpec,
    /// 当前执行主体经过统一工具过滤后是否保留该工具。
    pub enabled: bool,
    /// 角色工具来源链；特殊工具可以拥有空集合。
    pub sources: Vec<Vec<capability::Source>>,
}

/// 权威工具组目录的只读投影。
#[derive(Clone, Debug, ComponentValue, PortableValue)]
#[component_value(name = "agent.inspected_tool_group", version = 1)]
pub struct InspectedToolGroup {
    /// 组说明及显式工具、组引用。
    pub definition: capability::Definition,
    /// 当前候选修订。
    pub revision: u64,
    /// 当前版本的可信批准状态。
    pub approved: bool,
    /// 提供者当前代次的存活状态。
    pub live: bool,
    /// 已声明并等待外部发现。
    pub pending: bool,
    /// 当前角色的有效选择图是否包含该组。
    pub selected: bool,
}

/// 冻结的权限要求与批准配置；实际执行会重新求值。
#[derive(Clone, Debug, ComponentValue, PortableValue)]
#[component_value(name = "agent.tool_inspection_permissions", version = 1)]
pub struct ToolInspectionPermissions {
    /// 当前角色启用的权限类别。
    pub categories: Vec<Permission>,
    /// 写工具是否要求可信确认。
    pub confirm_write: bool,
    /// 应用配置的字段规则。
    pub workspace_rules: Vec<permission::Rule>,
    /// 角色字段规则。
    pub role_rules: Vec<permission::Rule>,
    /// 当前可信用户批准策略。
    pub approval: ToolInspectionApproval,
    /// 参数级规则尚未求值。
    pub arguments: ArgumentPolicyStatus,
}

/// 单次 Actor 读取产生的工具检查结果。
#[derive(Clone, Debug, ComponentValue, PortableValue)]
#[component_value(name = "agent.tool_inspection", version = 1)]
pub struct ToolInspection {
    /// 查询目标。
    pub agent: Id,
    /// Actor 读取时的状态序号；组修订及工具代次随条目冻结。
    pub revision: u64,
    /// 当前会话。
    pub session: Id,
    /// 当前执行主体，包含普通会话执行。
    pub execution: Option<Id>,
    /// 当前执行租约。
    pub lease: Option<u64>,
    /// 与执行及租约匹配的 Run。
    pub run: Option<Id>,
    /// 当前角色名。
    pub role: String,
    /// Agent 自身是否启用。
    pub agent_enabled: bool,
    /// 本次展示范围。
    pub mode: ToolInspectionMode,
    /// 工具条目，Enabled 保持真实目录顺序。
    pub tools: Vec<InspectedTool>,
    /// 权威组条目，Enabled 只包含选中组。
    pub groups: Vec<InspectedToolGroup>,
    /// 角色显式工具声明。
    pub role_tools: Vec<String>,
    /// 角色显式组声明。
    pub role_groups: Vec<String>,
    /// 角色显式停用工具。
    pub disabled_tools: Vec<String>,
    /// 角色显式停用组。
    pub disabled_groups: Vec<String>,
    /// 权限要求及批准配置。
    pub permissions: ToolInspectionPermissions,
    /// 当前执行的显式工具授权上限。
    pub authority: Option<Vec<String>>,
    /// 当前执行的角色权限上限。
    pub ceiling: Option<String>,
    /// 展示提示。
    pub warnings: Vec<String>,
}

/// 当前 Agent 继承的可信批准配置。
#[derive(Clone, Debug, ComponentValue, PortableValue)]
#[component_value(name = "agent.tool_inspection_approval", version = 1)]
pub struct ToolInspectionApproval {
    /// 策略修订。
    pub revision: u64,
    /// 当前 Agent 的有效自动批准开关。
    pub yolo: bool,
    /// 工作区字段策略。
    pub workspace_rules: Vec<permission::Rule>,
    /// 当前 Agent 字段策略。
    pub agent_rules: Vec<permission::Rule>,
    /// 工作区 JSON 正则批准规则。
    pub workspace_patterns: Vec<ToolInspectionApprovalPattern>,
    /// 当前 Agent JSON 正则批准规则。
    pub agent_patterns: Vec<ToolInspectionApprovalPattern>,
}

/// 等待实际参数匹配的批准规则。
#[derive(Clone, Debug, ComponentValue, PortableValue)]
#[component_value(name = "agent.tool_inspection_pattern", version = 1)]
pub struct ToolInspectionApprovalPattern {
    /// 稳定规则 ID。
    pub id: Id,
    /// 精确工具名。
    pub tool: String,
    /// 参数 JSON 正则。
    pub pattern: String,
}
