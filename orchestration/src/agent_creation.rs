//! 独立 Agent 创建请求与纯角色选择；由 Actor 后续提交角色与 Agent。
use crate::{Error, Id, Result, Role, capability};
use composition_compat::{ComponentValue, PortableValue, path::PathValue};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[path = "agent_creation_tool.rs"]
mod tool;
pub(crate) use tool::{parse_tool, tool_schema};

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

/// 返回所选角色与专属新角色标记；输入目录及角色表始终保持原样。
/// 父 Run/Task 的实时领域授权由后续 Actor 接线同步核对。
pub(crate) fn selected_role(
    request: &CreateAgentRequest,
    roles: &BTreeMap<String, Role>,
    parent: &Role,
    directory: &capability::Directory,
) -> Result<(Role, bool)> {
    if !parent.manage {
        return Err(denied("parent.manage required"));
    }
    if request.name.trim().is_empty()
        || request.name.len() > 128
        || request.name.chars().any(char::is_control)
    {
        return Err(Error::InvalidArguments(
            "agent.create: name requires 1..128 bytes without controls".into(),
        ));
    }
    let (role, created) = candidate_role(&request.role, roles)?;
    role.validate()?;
    validate_parent_limits(parent, &role, directory)?;
    Ok((role, created))
}

pub(crate) fn candidate_role(
    choice: &RoleChoice,
    roles: &BTreeMap<String, Role>,
) -> Result<(Role, bool)> {
    let RoleChoice::Dedicated {
        name,
        system_prompt,
        tools,
        capabilities,
        write,
        execute,
        manage,
        confirm_write,
    } = choice
    else {
        let RoleChoice::Existing { name } = choice else {
            unreachable!()
        };
        return roles
            .get(name)
            .cloned()
            .map(|role| (role, false))
            .ok_or_else(|| {
                Error::Unknown(format!("agent.create role: {name}"))
            });
    };
    if roles.contains_key(name) {
        return Err(Error::InvalidArguments(
            "agent.create: dedicated role name already exists".into(),
        ));
    }
    if system_prompt.trim().is_empty() || system_prompt.len() > 2 * 1024 * 1024
    {
        return Err(Error::InvalidArguments(
            "agent.create: inline prompt requires 1..2097152 bytes".into(),
        ));
    }
    Ok((
        Role {
            name: name.clone(),
            system_prompt: system_prompt.clone(),
            system_prompt_file: None,
            tools: tools.clone(),
            capabilities: capabilities.clone(),
            permissions: vec![],
            disabled_tools: vec![],
            disabled_capabilities: vec![],
            write: *write,
            execute: *execute,
            manage: *manage,
            confirm_write: *confirm_write,
        },
        true,
    ))
}

fn validate_parent_limits(
    parent: &Role,
    role: &Role,
    directory: &capability::Directory,
) -> Result<()> {
    if (role.write && !parent.write)
        || (role.execute && !parent.execute)
        || (role.manage && !parent.manage)
    {
        return Err(denied("role permission exceeds parent"));
    }
    if parent.confirm_write && !role.confirm_write {
        return Err(denied("parent.confirm_write required"));
    }
    let parent_selection = directory.resolve(parent)?;
    let selection = directory.resolve(role)?;
    for tool in selection.names() {
        if !parent_selection.contains(&tool) {
            return Err(denied(&format!(
                "tool exceeds parent selection: {tool}"
            )));
        }
    }
    Ok(())
}

fn denied(reason: &str) -> Error {
    Error::PermissionDenied(format!("agent.create: {reason}"))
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

#[cfg(test)]
#[path = "agent_creation_tests.rs"]
mod tests;
