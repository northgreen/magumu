//! 独立主体创建请求与持久授权记录。
use crate::{Id, Role};
use composition_compat::{ComponentValue, PortableValue, path::PathValue};
use serde::{Deserialize, Serialize};
/// 独立 Agent 的创建输入；新 Agent 的生命周期独立于父 Run。
#[derive(
    Clone, Debug, Serialize, Deserialize, ComponentValue, PortableValue,
)]
#[component_value(name = "agent.create_request", version = 1)]
#[serde(deny_unknown_fields)]
pub struct CreateAgentRequest {
    /// Agent 名称，1..=128 个 UTF-8 字节，须有正文且无控制字符。
    pub name: String,
    /// 复用已有角色，或创建名称唯一、保留旧角色的专属角色。
    pub role: RoleChoice,
    /// 模型选择交由 Actor 的 select_model 处理。
    pub model: String,
    /// 原平台路径数据原样保留；选择角色时无需访问文件系统。
    #[serde(with = "workspace_wire")]
    pub workspace: PathValue,
}

/// 独立 Agent 的创建授权；父 Run 结束时 Agent 继续存在。
/// 源 Execution 仍可实时约束 Agent，授权交由既有任务与权限域核对。
#[derive(
    Clone, Debug, Serialize, Deserialize, ComponentValue, PortableValue,
)]
#[component_value(name = "agent.created_agent_grant", version = 1)]
#[serde(deny_unknown_fields)]
pub struct CreatedAgentGrant {
    /// 创建者的 Agent 身份。
    pub creator: Id,
    /// 创建来源的 Execution 身份，保留实时授权关联。
    pub source_execution: Id,
    /// Actor 创建时保留当前角色、完整字段规则与确认位。
    /// 工具及能力集合由 Actor 后续冻结为精确工具名。
    pub ceiling: Role,
}

/// 仅保存动态专属角色；原配置角色由现有配置持有。
#[derive(
    Clone, Debug, Serialize, Deserialize, ComponentValue, PortableValue,
)]
#[component_value(name = "agent.created_role", version = 1)]
#[serde(deny_unknown_fields)]
pub struct DedicatedRole {
    /// 专属角色完整值，role.name 是唯一角色身份。
    pub role: Role,
}

/// 专属角色名须唯一，创建时保留所有已有角色。
#[derive(
    Clone, Debug, Serialize, Deserialize, ComponentValue, PortableValue,
)]
#[component_value(name = "agent.create_role_choice", version = 1)]
#[serde(tag = "kind", content = "value", deny_unknown_fields)]
pub enum RoleChoice {
    /// 复用真实存在的角色，仍须核对父角色授权。
    Existing {
        /// 已有角色的精确名称。
        name: String,
    },
    /// 原子创建专属角色；仅接收内联提示词。
    Dedicated {
        /// 唯一角色名，遵循 Role::validate，须有正文且无控制字符。
        name: String,
        /// 内联提示词须有正文，长度为 1..=2MiB UTF-8 字节。
        system_prompt: String,
        /// 精确工具名；展开后的选择须包含于父角色的有效选择。
        tools: Vec<String>,
        /// 精确能力组名，与 tools 共同展开后核对父角色授权。
        capabilities: Vec<String>,
        /// 写权限，受父角色权限位约束。
        write: bool,
        /// 执行权限，受父角色权限位约束。
        execute: bool,
        /// 管理权限，受父角色权限位约束。
        manage: bool,
        /// 父角色要求写确认时必须保留确认。
        confirm_write: bool,
    },
}
// PathValue 自身仅提供组件编码；请求 JSON 显式保留两种原平台编码。
mod workspace_wire {
    use super::*;

    #[derive(Serialize, Deserialize)]
    #[serde(tag = "kind", content = "value", deny_unknown_fields)]
    enum EncodedPath {
        Unix { bytes: Vec<u8> },
        Windows { units: Vec<u16> },
    }

    pub(super) fn serialize<S: serde::Serializer>(
        path: &PathValue,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        let wire = match path {
            PathValue::Unix { bytes } => EncodedPath::Unix {
                bytes: bytes.0.clone(),
            },
            PathValue::Windows { units } => EncodedPath::Windows {
                units: units.clone(),
            },
        };
        wire.serialize(serializer)
    }

    pub(super) fn deserialize<'de, D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<PathValue, D::Error> {
        Ok(match EncodedPath::deserialize(deserializer)? {
            EncodedPath::Unix { bytes } => PathValue::Unix {
                bytes: composition_compat::Bytes(bytes),
            },
            EncodedPath::Windows { units } => PathValue::Windows { units },
        })
    }
}
