//! 只解释当前主体的工具能力，既不发布宿主组件图，也不改变授权。
use super::Authorization;
use crate::coordinator::Engine;
use crate::*;
use serde_json::{Value, json};

pub(super) const DESCRIPTION: &str = concat!(
    "解释当前agent的限域有效工具能力，返回角色白名单、任务上限、",
    "缺少工具组件、字段策略拒绝或待确认；绝非宿主组件图。",
    "省略tool只列本角色声明，指定tool只回答该工具。",
    "arguments可提供待调用参数用于字段策略预检；预检不会授权执行，",
    "真实调用仍复核代次与权限。",
    "例：{\"tool\":\"fs.read\",\"arguments\":{\"path\":\"src/lib.rs\"}}。",
);
pub(super) fn schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "tool": {"type": "string", "minLength": 1, "maxLength": 128,
                "description": "待解释的精确工具名，省略只看本角色清单"},
            "arguments": {"type": "object",
                "description": "指定tool时的候选参数，用于Schema与字段策略预检"}
        },
        "additionalProperties": false
    })
}
impl Engine {
    pub(super) fn tool_directory(
        &self,
        agent: &Agent,
        task: &Execution,
        catalog: Vec<ToolSpec>,
    ) -> Result<Authorization> {
        let tools = self.context_tools(agent, Some(task), catalog)?;
        Ok(Authorization::Special(
            json!({"kind": "tool_catalog", "tools": tools,
            "scope": {"agent": agent.id, "role": agent.role, "task": task.id},
            "policy": "角色与任务交集；字段策略仍于真实调用时复核"}),
        ))
    }
    pub(super) fn tool_capabilities(
        &self,
        run: Id,
        agent: &Agent,
        task: &Execution,
        args: &Value,
        mut catalog: Vec<ToolSpec>,
    ) -> Result<Authorization> {
        if args.get("arguments").is_some() && args.get("tool").is_none() {
            return Err(Error::InvalidArguments("arguments需要tool".into()));
        }
        let role = self.role_of(&agent.role)?;
        let names = args["tool"]
            .as_str()
            .map(|name| vec![name.to_owned()])
            .unwrap_or(self.capabilities.resolve(role)?.names());
        catalog.extend(super::policy::special_specs());
        let entries = names
            .iter()
            .map(|name| {
                self.explain_tool(
                    run,
                    agent,
                    task,
                    &catalog,
                    name,
                    args.get("arguments"),
                )
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(Authorization::Special(json!({
            "agent": agent.id, "role": agent.role, "task": task.id, "run": run,
            "workspace": agent.workspace, "policy_revision": self.snapshot.approval.revision,
            "entries": entries, "scope": "current_subject_tools_only",
            "selection": self.capabilities.resolve(role)?,
            "rename": {"component.list": "tools.list"}
        })))
    }
    fn explain_tool(
        &self,
        run: Id,
        agent: &Agent,
        task: &Execution,
        catalog: &[ToolSpec],
        name: &str,
        arguments: Option<&Value>,
    ) -> Result<Value> {
        let role = self.role_of(&agent.role)?;
        if !self.capabilities.resolve(role)?.contains(name) {
            return Ok(json!({"tool": name, "status": "role_whitelist"}));
        }
        let Some(spec) = catalog.iter().find(|spec| spec.name == name) else {
            return Ok(json!({"tool": name, "status": "component_missing"}));
        };
        if !self.role_allows(role, name, &spec.permission) {
            return Ok(json!({"tool": name, "status": "role_permission"}));
        }
        if !self.task_allows(task.id, name, &spec.permission) {
            return Ok(json!({"tool": name, "status": "task_ceiling"}));
        }
        let Some(arguments) = arguments else {
            return Ok(
                json!({"tool": name, "status": "argument_policy_pending",
                "generation": spec.generation}),
            );
        };
        crate::schema::validate(&spec.input, arguments)?;
        let decision =
            self.explain_field_policy(agent.id, task.id, run, spec, arguments)?;
        let confirmation =
            matches!(spec.permission, Permission::Execute | Permission::Manage)
                || (spec.permission == Permission::Write && role.confirm_write);
        let policy = match &decision {
            Some(crate::permission::Decision::Deny(denied)) => json!({
                "source": denied.source.label(), "rule": denied.rule,
                "revision": denied.revision,
            }),
            Some(crate::permission::Decision::Allow { source, rule }) => {
                json!({
                    "source": source, "rule": rule,
                    "revision": self.snapshot.approval.revision,
                })
            }
            _ => json!({"revision": self.snapshot.approval.revision}),
        };
        let status = match decision {
            Some(crate::permission::Decision::Deny(_)) => "policy_denied",
            Some(crate::permission::Decision::Ask) => "confirmation_required",
            Some(crate::permission::Decision::Allow { .. }) => "allowed",
            None if confirmation => "confirmation_required",
            None => "allowed",
        };
        Ok(
            json!({"tool": name, "status": status, "generation": spec.generation,
            "execution_authorized": false, "policy": policy}),
        )
    }
}
