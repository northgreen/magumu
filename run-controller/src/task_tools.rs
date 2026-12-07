//! 模型任务工具的严格边缘与受限命令投影。
use crate::coordinator::Engine;
use crate::dispatch::TaskDraft;
use crate::runner::Authorization;
use crate::*;
use serde::Deserialize;
use serde_json::json;

pub(crate) fn is_exit(name: &str) -> bool {
    matches!(name, "task_complete" | "task_stop" | "task_review")
}

pub(crate) fn exit_specs() -> Vec<ToolSpec> {
    let mut stop = crate::task_completion::spec();
    stop.name = "task_stop".into();
    stop.description = "以明确理由停止当前任务；blocked表示可恢复阻塞，\
        evidence保存成果及副作用。必须单独调用。"
        .into();
    stop.input = json!({
        "type": "object", "properties": {
            "blocked": {"type": "boolean"},
            "reason": {"type": "string", "minLength": 1, "maxLength": 8192},
            "evidence": {"type": "string", "maxLength": 8192}
        }, "required": ["blocked", "reason", "evidence"],
        "additionalProperties": false
    });
    let mut review = stop.clone();
    review.name = "task_review".into();
    review.description = "独立审查当前宿主绑定的成果，accepted与reason给出\
        结构化结论；排空后应用。必须单独调用。"
        .into();
    review.input = json!({
        "type": "object", "properties": {
            "accepted": {"type": "boolean"},
            "reason": {"type": "string", "minLength": 1, "maxLength": 8192}
        }, "required": ["accepted", "reason"], "additionalProperties": false
    });
    vec![crate::task_completion::spec(), stop, review]
}

pub(crate) fn parse_exit(call: &ToolCall) -> Result<TaskExit> {
    let text = |name: &str| {
        call.arguments[name]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| Error::InvalidArguments(name.into()))
    };
    let flag = |name: &str| {
        call.arguments[name]
            .as_bool()
            .ok_or_else(|| Error::InvalidArguments(name.into()))
    };
    match call.name.as_str() {
        "task_complete" => Ok(TaskExit::Complete(text("summary")?)),
        "task_stop" => Ok(TaskExit::Stop {
            blocked: flag("blocked")?,
            reason: text("reason")?,
            evidence: text("evidence")?,
        }),
        "task_review" => Ok(TaskExit::Review(ReviewVerdict {
            accepted: flag("accepted")?,
            reason: text("reason")?,
        })),
        _ => Err(Error::InvalidArguments("未知退出工具".into())),
    }
}

pub(crate) fn management_spec() -> ToolSpec {
    ToolSpec {
        name: "task.manage".into(),
        description: "管理任务：create创建，assign仅分配，start开始，\
            dependencies替换依赖，split等价拆分，stop停止。变更已有任务\
            须提供revision；当前执行者、创建者或父委派域内任务可管理。"
            .into(),
        input: json!({
            "type": "object", "properties": {
                "action": {"type": "string", "enum": ["create", "assign",
                    "start", "dependencies", "split", "stop"]},
                "task": {"type": "integer"},
                "revision": {"type": "integer"},
                "agent": {"type": "integer"},
                "title": {"type": "string"},
                "acceptance": {"type": "string"},
                "dependencies": {"type": "array", "items": {"type": "integer"}},
                "nodes": {"type": "array", "items": {
                    "type": "object", "properties": {
                        "title": {"type": "string"},
                        "acceptance": {"type": "string"},
                        "coverage": {"type": "string"},
                        "dependencies": {"type": "array",
                            "items": {"type": "integer"}},
                        "agent": {"type": "integer"}
                    }, "required": ["title", "acceptance", "coverage",
                        "dependencies"], "additionalProperties": false
                }},
                "blocked": {"type": "boolean"},
                "reason": {"type": "string"},
                "evidence": {"type": "string"}
            }, "required": ["action"], "additionalProperties": false
        }),
        output: json!({"type": "object"}),
        generation: 0,
        permission: Permission::Manage,
        parallel: false,
        default_policy: None,
    }
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Management {
    Create {
        title: String,
        acceptance: String,
        #[serde(default)]
        dependencies: Vec<Id>,
    },
    Assign {
        task: Id,
        revision: u64,
        agent: Id,
    },
    Start {
        task: Id,
        revision: u64,
    },
    Dependencies {
        task: Id,
        revision: u64,
        dependencies: Vec<Id>,
    },
    Split {
        task: Id,
        revision: u64,
        nodes: Vec<TaskSplitNode>,
    },
    Stop {
        task: Id,
        revision: u64,
        blocked: bool,
        reason: String,
        evidence: String,
    },
}
impl Engine {
    pub(crate) fn manage_task_tool(
        &mut self,
        run: Id,
        call: &ToolCall,
    ) -> Result<Authorization> {
        let execution = self
            .snapshot
            .runs
            .get(&run)
            .ok_or(Error::Cancelled)?
            .clone();
        let parsed: Management = serde_json::from_value(call.arguments.clone())
            .map_err(|error| Error::InvalidArguments(error.to_string()))?;
        let command = match parsed {
            Management::Create {
                title,
                acceptance,
                dependencies,
            } => {
                let owner = self
                    .snapshot
                    .subject(execution.agent)
                    .ok_or(Error::Cancelled)?;
                let mut ceiling = self.role_of(&owner.role)?.clone();
                let source = self
                    .snapshot
                    .execution(execution.task)
                    .ok_or(Error::Cancelled)?
                    .clone();
                ceiling.tools = self
                    .capabilities
                    .resolve(&ceiling)?
                    .names()
                    .into_iter()
                    .filter(|name| {
                        source
                            .authority
                            .as_ref()
                            .is_none_or(|allowed| allowed.contains(name))
                    })
                    .collect();
                ceiling.capabilities.clear();
                let id = self.insert_task(TaskDraft {
                    title,
                    acceptance,
                    dependencies,
                    parent: self
                        .snapshot
                        .tasks
                        .contains_key(&execution.task)
                        .then_some(execution.task),
                    budget: None,
                    blocks: vec![],
                })?;
                let task = self.snapshot.tasks.get_mut(&id).unwrap();
                task.authority = Some(ceiling.tools.clone());
                task.ceiling = Some(ceiling.clone());
                task.handoff_ceilings = source.handoff_ceilings;
                task.handoff_ceilings
                    .insert(run, source.ceiling.unwrap_or(ceiling));
                self.snapshot.task_metadata.get_mut(&id).unwrap().creator =
                    Some(execution.agent);
                self.publish(EventKind::Changed);
                return Ok(Authorization::Special(json!({"task": id,
                    "revision": self.snapshot.tasks[&id].revision})));
            }
            Management::Assign {
                task,
                revision,
                agent,
            } => Command::AssignTask {
                task,
                revision,
                agent,
            },
            Management::Start { task, revision } => {
                Command::StartAssignedTask { task, revision }
            }
            Management::Dependencies {
                task,
                revision,
                dependencies,
            } => Command::SetTaskDependencies {
                task,
                revision,
                dependencies,
            },
            Management::Split {
                task,
                revision,
                nodes,
            } => Command::SplitTask {
                task,
                revision,
                nodes,
            },
            Management::Stop {
                task,
                revision,
                blocked,
                reason,
                evidence,
            } => Command::StopTask {
                task,
                revision,
                blocked,
                reason,
                evidence,
            },
        };
        let target = match &command {
            Command::AssignTask { task, .. }
            | Command::StartAssignedTask { task, .. }
            | Command::SetTaskDependencies { task, .. }
            | Command::SplitTask { task, .. }
            | Command::StopTask { task, .. } => Some(*task),
            _ => None,
        };
        if let Some(target) = target {
            let task =
                self.snapshot.tasks.get(&target).ok_or(Error::Cancelled)?;
            if task.assigned != Some(execution.agent)
                && task.parent != Some(execution.task)
                && self
                    .snapshot
                    .task_metadata(target)
                    .is_none_or(|m| m.creator != Some(execution.agent))
            {
                return Err(Error::PermissionDenied(
                    "任务管理超出归属域".into(),
                ));
            }
        }
        let id = self.command_internal(command)?;
        Ok(Authorization::Special(json!({"task": id,
            "revision": self.snapshot.tasks[&id].revision,
            "state": self.snapshot.tasks[&id].state})))
    }
}
