//! 独立 Agent 创建请求与纯角色选择；由 Actor 后续提交角色与 Agent。
use crate::{Error, Result, Role, capability};
use std::collections::BTreeMap;

#[path = "agent_creation_tool.rs"]
mod tool;
pub(crate) use tool::{parse_tool, tool_schema};

/// 独立 Agent 的创建输入；新 Agent 的生命周期独立于父 Run。
pub use magumu_session_api::agent_creation::CreateAgentRequest;

/// 独立 Agent 的创建授权；父 Run 结束时 Agent 继续存在。
/// 源 Execution 仍可实时约束 Agent，授权交由既有任务与权限域核对。
pub use magumu_session_api::agent_creation::CreatedAgentGrant;

/// 仅保存动态专属角色；原配置角色由现有配置持有。
pub use magumu_session_api::agent_creation::DedicatedRole;

/// 专属角色名须唯一，创建时保留所有已有角色。
pub use magumu_session_api::agent_creation::RoleChoice;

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

#[cfg(test)]
#[path = "agent_creation_tests.rs"]
mod tests;
