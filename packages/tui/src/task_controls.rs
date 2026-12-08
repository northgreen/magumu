//! 显式任务的用户入口；输入只构造可信命令，业务转换归协调器。
use super::*;
use serde::Deserialize;

impl Ui {
    /// 动作参数在进入处理器前按同一拥有型结构解码。
    pub(crate) fn task_control_parameters(
        id: &str,
        args: &serde_json::Value,
    ) -> bool {
        match id {
            "agent.task.create" => json_value::<Create>(args).is_ok_and(|v| {
                !v.title.trim().is_empty() && !v.acceptance.trim().is_empty()
            }),
            "agent.task.assign" => {
                json_value::<Assign>(args).is_ok_and(|v| v.agent > 0)
            }
            "agent.task.dependencies" => json_value::<Dependencies>(args)
                .is_ok_and(|v| v.dependencies.iter().all(|id| *id > 0)),
            "agent.task.split" => {
                json_value::<Split>(args).is_ok_and(|v| !v.nodes.is_empty())
            }
            "agent.task.rework" => json_value::<Rework>(args)
                .is_ok_and(|v| !v.instruction.trim().is_empty()),
            _ => false,
        }
    }

    /// 管理命令沿当前权威修订构造；普通正文和模型工具保持各自入口。
    pub(super) fn command_task_controls(
        &mut self,
        name: &str,
        text: &str,
        tokens: &[Token],
    ) -> Result<Option<Command>> {
        if name == "/new-task" {
            let (title, acceptance) = task_body(&raw_after(text, tokens, 1))?;
            return Ok(Some(Command::CreateTask {
                title,
                acceptance,
                parent: None,
                dependencies: vec![],
            }));
        }
        let task = Self::parse_id(tokens.get(1).map(|t| t.value.as_str()))?;
        let revision = self.task_revision(task)?;
        let command = match name {
            "/run-task" => Command::StartAssignedTask { task, revision },
            "/dependencies" => Command::SetTaskDependencies {
                task,
                revision,
                dependencies: dependencies(&raw_after(text, tokens, 2))?,
            },
            "/split-task" => Command::SplitTask {
                task,
                revision,
                nodes: json_input(&raw_after(text, tokens, 2))?,
            },
            "/stop-task" => {
                let blocked = match tokens.get(2).map(|t| t.value.as_str()) {
                    Some("blocked") => true,
                    Some("failed") => false,
                    _ => {
                        return Err(Error::InvalidArguments(
                            "停止类别须为 blocked 或 failed".into(),
                        ));
                    }
                };
                let (reason, evidence) =
                    stop_reason(&raw_after(text, tokens, 3))?;
                Command::StopTask {
                    task,
                    revision,
                    blocked,
                    reason,
                    evidence,
                }
            }
            "/inspect-task" => {
                self.show_task_details(task)?;
                return Ok(None);
            }
            _ => {
                return Err(Error::InvalidArguments(
                    "未知的任务管理命令，请输入 /help 查看可用任务命令".into(),
                ));
            }
        };
        Ok(Some(command))
    }

    /// 面板动作与 slash 命令共用真实选择身份与同一业务命令。
    pub(crate) fn task_control_action(
        &mut self,
        id: &str,
        args: &serde_json::Value,
    ) -> Result<Option<Command>> {
        if id == "agent.task.create" {
            let input: Create = json_value(args)?;
            if input.title.trim().is_empty()
                || input.acceptance.trim().is_empty()
            {
                return Err(Error::InvalidArguments(
                    "任务正文与验收标准须有内容".into(),
                ));
            }
            return Ok(Some(Command::CreateTask {
                title: input.title,
                acceptance: input.acceptance,
                parent: None,
                dependencies: vec![],
            }));
        }
        let selected = self.task().ok_or_else(|| {
            Error::InvalidTransition("请先选择任务节点".into())
        })?;
        let (task, revision) = (selected.id, selected.revision);
        let command = match id {
            "agent.task.start" => Command::StartAssignedTask { task, revision },
            "agent.task.assign" => Command::AssignTask {
                task,
                revision,
                agent: json_value::<Assign>(args)?.agent,
            },
            "agent.task.dependencies" => Command::SetTaskDependencies {
                task,
                revision,
                dependencies: json_value::<Dependencies>(args)?.dependencies,
            },
            "agent.task.split" => Command::SplitTask {
                task,
                revision,
                nodes: json_value::<Split>(args)?.nodes,
            },
            "agent.task.rework" => Command::Rework {
                task,
                revision,
                instruction: json_value::<Rework>(args)?.instruction,
            },
            "agent.task.details" => {
                self.show_task_details(task)?;
                return Ok(None);
            }
            _ => {
                return Err(Error::InvalidArguments("未知任务管理动作".into()));
            }
        };
        Ok(Some(command))
    }

    /// 成果、审查及拆分前影子均来自同一快照，详情页保持只读。
    fn show_task_details(&mut self, task: Id) -> Result<()> {
        let record = self
            .snapshot
            .tasks
            .get(&task)
            .ok_or_else(|| Error::Unknown(format!("task {task}")))?;
        let detail = serde_json::to_string_pretty(&serde_json::json!({
            "task": record,
            "metadata": self.snapshot.task_metadata.get(&task),
        }))?;
        self.help_document(
            253,
            "TASK DETAILS",
            format!("任务 #{task}\n\n{detail}"),
        )
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Create {
    title: String,
    acceptance: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Assign {
    agent: Id,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Dependencies {
    dependencies: Vec<Id>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Split {
    nodes: Vec<TaskSplitNode>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Rework {
    instruction: String,
}

fn json_input<T: serde::de::DeserializeOwned>(text: &str) -> Result<T> {
    serde_json::from_str(text).map_err(|error| {
        Error::InvalidArguments(format!("任务参数须为有效 JSON：{error}"))
    })
}
fn json_value<T: serde::de::DeserializeOwned>(
    value: &serde_json::Value,
) -> Result<T> {
    serde_json::from_value(value.clone()).map_err(|error| {
        Error::InvalidArguments(format!("任务动作参数无效：{error}"))
    })
}

/// 分隔符之后的验收正文原样保留；缺省采用人工验收。
fn task_body(body: &str) -> Result<(String, String)> {
    let (title, acceptance) = body
        .split_once('|')
        .map(|(title, acceptance)| (title, acceptance.to_owned()))
        .unwrap_or((body, "由可信用户验收执行结果".into()));
    if title.trim().is_empty() || acceptance.trim().is_empty() {
        return Err(Error::InvalidArguments(
            "任务正文与验收标准须有内容".into(),
        ));
    }
    Ok((title.to_owned(), acceptance))
}

fn dependencies(body: &str) -> Result<Vec<Id>> {
    if body.trim() == "none" {
        return Ok(vec![]);
    }
    let ids = body
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|id| !id.is_empty())
        .map(|id| {
            id.parse::<Id>().ok().filter(|id| *id > 0).ok_or_else(|| {
                Error::InvalidArguments("依赖 ID 须为正整数".into())
            })
        })
        .collect::<Result<Vec<_>>>()?;
    if ids.is_empty() {
        return Err(Error::InvalidArguments(
            "请列出依赖 ID，或用 none 清空".into(),
        ));
    }
    Ok(ids)
}

fn stop_reason(body: &str) -> Result<(String, String)> {
    let (reason, evidence) = body
        .split_once('|')
        .unwrap_or((body, "用户通过 /stop-task 显式请求停止"));
    if reason.trim().is_empty() || evidence.trim().is_empty() {
        return Err(Error::InvalidArguments("停止理由与证据须有内容".into()));
    }
    Ok((reason.to_owned(), evidence.to_owned()))
}

#[cfg(test)]
#[path = "task_controls_tests.rs"]
mod tests;
