//! 当前主体、声明图和内存角色在 Actor 同一修订内读取。
use crate::config::roles::{self, RawRole, ResolvedRole, RoleMode};
use crate::coordinator::Engine;
use crate::*;
use composition_compat::Data;
use magumu_session_api::role_inspection::*;
use serde_json::Value;

#[cfg(test)]
#[path = "role_inspection_tests.rs"]
mod tests;

const FIELDS: &[&str] = &[
    "name",
    "extends",
    "mode",
    "system_prompt",
    "system_prompt_file",
    "tools",
    "capabilities",
    "permissions",
    "disabled_tools",
    "disabled_capabilities",
    "write",
    "execute",
    "manage",
    "confirm_write",
];

impl Engine {
    pub(crate) fn inspect_roles(
        &self,
        request: RoleInspectionRequest,
    ) -> Result<RoleInspection> {
        let agent = self
            .snapshot
            .agents
            .get(&request.agent)
            .ok_or_else(|| Error::Unknown("agent".into()))?;
        let mut entries = self.role_inspection_entries()?;
        let roots = select_entries(&mut entries, &agent.role, request.mode)?;
        Ok(RoleInspection {
            agent: agent.id,
            revision: self.snapshot.sequence,
            session: agent.session,
            current_role: agent.role.clone(),
            mode: request.mode,
            roots,
            roles: entries,
        })
    }

    fn role_inspection_entries(&self) -> Result<Vec<InspectedRole>> {
        let loaded: Vec<Role> = self
            .snapshot
            .roles
            .values()
            .filter(|role| role.name != roles::ROOT_ROLE)
            .cloned()
            .collect();
        let document =
            self.config.role_declarations.inspection_document(&loaded)?;
        let raw: Vec<RawRole> = serde_json::from_value(document.clone())
            .map_err(|error| Error::Configuration(error.to_string()))?;
        let mut entries = vec![root_entry()?];
        for (index, resolved) in roles::resolve(&raw)?.into_iter().enumerate() {
            let effective = self
                .snapshot
                .roles
                .get(&resolved.role.name)
                .ok_or_else(|| Error::Unknown("role".into()))?
                .clone();
            entries.push(role_entry(
                &raw[index],
                &document[index],
                resolved,
                effective,
            )?);
        }
        Ok(entries)
    }
}

fn select_entries(
    entries: &mut Vec<InspectedRole>,
    current: &str,
    mode: RoleInspectionMode,
) -> Result<Vec<String>> {
    let lineage = entries
        .iter()
        .find(|role| role.name == current)
        .ok_or_else(|| Error::Unknown("role".into()))?
        .lineage
        .clone();
    if mode == RoleInspectionMode::All {
        return Ok(entries.iter().map(|role| role.name.clone()).collect());
    }
    entries.retain(|role| lineage.contains(&role.name));
    Ok(vec![current.into()])
}

fn role_entry(
    raw: &RawRole,
    value: &Value,
    resolved: ResolvedRole,
    effective: Role,
) -> Result<InspectedRole> {
    Ok(InspectedRole {
        name: effective.name.clone(),
        parent: Some(
            raw.extends
                .clone()
                .unwrap_or_else(|| roles::ROOT_ROLE.into()),
        ),
        lineage: resolved.lineage,
        builtin: false,
        mode: match raw.mode {
            RoleMode::Merge => "merge",
            RoleMode::Replace => "replace",
        }
        .into(),
        declaration: declaration(value)?,
        effective,
        sources: resolved.sources,
        changes: resolved.changes,
    })
}

fn declaration(value: &Value) -> Result<Vec<RoleDeclarationField>> {
    FIELDS
        .iter()
        .map(|field| {
            Ok(RoleDeclarationField {
                field: (*field).into(),
                value: value
                    .get(*field)
                    .cloned()
                    .map(Data::from_json)
                    .transpose()
                    .map_err(|error| {
                        Error::Protocol(format!("角色声明数据：{error}"))
                    })?,
            })
        })
        .collect()
}

fn root_entry() -> Result<InspectedRole> {
    let effective = roles::root_role();
    let mut value = serde_json::to_value(&effective)
        .map_err(|error| Error::Configuration(error.to_string()))?;
    for field in ["disabled_tools", "disabled_capabilities"] {
        value[field] = serde_json::json!([]);
    }
    // 根节点仅用于展示，来源从真实根值生成。
    Ok(InspectedRole {
        name: effective.name.clone(),
        parent: None,
        lineage: vec![roles::ROOT_ROLE.into()],
        builtin: true,
        mode: "builtin".into(),
        declaration: declaration(&value)?,
        effective,
        sources: roles::root_sources(),
        changes: vec![],
    })
}
