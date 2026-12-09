//! 工具检查只读取 Actor 当前主体和已冻结的目录。
use crate::capability::inspection::FrozenDirectory;
use crate::coordinator::Engine;
use crate::*;
use magumu_session_api::tool_inspection::*;

#[cfg(test)]
#[path = "tool_inspection_tests.rs"]
mod tests;

impl Engine {
    pub(crate) fn inspect_tools(
        &self,
        request: ToolInspectionRequest,
        mut catalog: Vec<ToolSpec>,
        frozen: &FrozenDirectory,
    ) -> Result<ToolInspection> {
        frozen.check_registration(&self.capabilities)?;
        let agent = self
            .snapshot
            .agents
            .get(&request.agent)
            .ok_or_else(|| Error::Unknown("agent".into()))?;
        let execution =
            agent.current.and_then(|id| self.snapshot.execution(id));
        let role = self
            .snapshot
            .roles
            .get(&agent.role)
            .ok_or_else(|| Error::Unknown("role".into()))?;
        let directory = &frozen.directory;
        let selection = directory.resolve(role)?;
        let enabled = self.context_tools_in_directory(
            agent,
            execution,
            catalog.clone(),
            directory,
        )?;
        catalog.extend(super::policy::special_specs());
        catalog.extend(crate::task_tools::exit_specs());
        catalog.push(crate::btw::feedback_spec());
        let specs = match request.mode {
            ToolInspectionMode::Enabled => enabled.clone(),
            ToolInspectionMode::All => unique_specs(catalog),
        };
        let tools = specs
            .into_iter()
            .map(|spec| InspectedTool {
                enabled: enabled.iter().any(|tool| tool.name == spec.name),
                sources: selection
                    .tools
                    .iter()
                    .find(|tool| tool.name == spec.name)
                    .map(|tool| tool.sources.clone())
                    .unwrap_or_default(),
                spec,
            })
            .collect();
        let groups = directory
            .inspection_groups(role, &selection)
            .into_iter()
            .filter(|group| {
                request.mode == ToolInspectionMode::All || group.selected
            })
            .collect();
        let run = execution.and_then(|execution| {
            self.snapshot
                .runs
                .values()
                .rev()
                .find(|run| {
                    run.agent == agent.id
                        && run.task == execution.id
                        && run.lease == execution.lease
                })
                .map(|run| run.id)
        });
        Ok(ToolInspection {
            agent: agent.id,
            revision: self.snapshot.sequence,
            session: agent.session,
            execution: execution.map(|execution| execution.id),
            lease: execution.map(|execution| execution.lease),
            run,
            role: role.name.clone(),
            agent_enabled: agent.enabled,
            mode: request.mode,
            tools,
            groups,
            role_tools: role.tools.clone(),
            role_groups: role.capabilities.clone(),
            disabled_tools: role.disabled_tools.clone(),
            disabled_groups: role.disabled_capabilities.clone(),
            permissions: permissions(
                role,
                &self.snapshot.approval,
                agent.id,
                self.config.permissions.clone(),
            ),
            authority: execution
                .and_then(|execution| execution.authority.clone()),
            ceiling: execution
                .and_then(|execution| execution.ceiling.as_ref())
                .map(|role| role.name.clone()),
            warnings: vec![
                "参数级策略尚未求值；实际执行按真实参数、实时权限及批准重新检查"
                    .into(),
            ],
        })
    }
}

fn unique_specs(specs: Vec<ToolSpec>) -> Vec<ToolSpec> {
    let mut names = std::collections::BTreeSet::new();
    specs
        .into_iter()
        .filter(|spec| names.insert(spec.name.clone()))
        .collect()
}

fn permissions(
    role: &Role,
    approval: &ApprovalPolicy,
    agent: Id,
    workspace_rules: Vec<permission::Rule>,
) -> ToolInspectionPermissions {
    let local = approval.agents.get(&agent).cloned().unwrap_or_default();
    let mut categories = vec![Permission::Read];
    for (allowed, category) in [
        (role.write, Permission::Write),
        (role.execute, Permission::Execute),
        (role.manage, Permission::Manage),
    ] {
        if allowed {
            categories.push(category);
        }
    }
    ToolInspectionPermissions {
        categories,
        workspace_rules,
        confirm_write: role.confirm_write,
        role_rules: role.permissions.clone(),
        arguments: ArgumentPolicyStatus::NotEvaluated,
        approval: ToolInspectionApproval {
            revision: approval.revision,
            yolo: approval.yolo(agent),
            workspace_rules: approval.workspace.permissions.clone(),
            agent_rules: local.permissions,
            workspace_patterns: patterns(&approval.workspace.rules),
            agent_patterns: patterns(&local.rules),
        },
    }
}

fn patterns(rules: &[ApprovalRule]) -> Vec<ToolInspectionApprovalPattern> {
    rules
        .iter()
        .map(|rule| ToolInspectionApprovalPattern {
            id: rule.id,
            tool: rule.tool.clone(),
            pattern: rule.pattern.clone(),
        })
        .collect()
}
