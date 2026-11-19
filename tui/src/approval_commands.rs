//! 用户批准策略命令；正则保留原始文本，不做shell引号或反斜杠解码
use crate::Ui;
use next_agent::{ApprovalScope, Command, Error, Result};
fn word(input: &str) -> (&str, &str) {
    let input = input.trim_start();
    let end = input.find(char::is_whitespace).unwrap_or(input.len());
    (&input[..end], input[end..].trim_start())
}
fn scope(ui: &Ui, input: &str) -> Result<(ApprovalScope, String)> {
    let (first, rest) = word(input);
    let (scope, rest) = match first {
        "--workspace" => (ApprovalScope::Workspace, rest),
        "--agent" => {
            let (id, rest) = word(rest);
            let id = id
                .parse()
                .map_err(|_| Error::InvalidArguments("--agent需要数字ID".into()))?;
            if !ui.snapshot.agents.contains_key(&id) {
                return Err(Error::Unknown("agent".into()));
            }
            (ApprovalScope::Agent(id), rest)
        }
        _ => (
            ApprovalScope::Agent(
                ui.agent()
                    .ok_or_else(|| Error::Unknown("当前agent".into()))?
                    .id,
            ),
            input,
        ),
    };
    Ok((scope, rest.to_owned()))
}
pub(crate) fn command(ui: &mut Ui, input: &str) -> Result<Option<Command>> {
    let (name, rest) = word(input);
    if name == "/yolo" {
        let (action, rest) = word(rest);
        let (action, rest) = if action.is_empty() || action.starts_with("--") {
            (
                "status",
                input
                    .trim_start()
                    .strip_prefix("/yolo")
                    .unwrap()
                    .trim_start(),
            )
        } else {
            (action, rest)
        };
        let (scope, tail) = scope(ui, rest)?;
        if !tail.is_empty() {
            return Err(Error::InvalidArguments(
                "/yolo [on|off|status] [--agent ID|--workspace]".into(),
            ));
        }
        return match action {
            "on" | "off" => Ok(Some(Command::SetYolo {
                scope,
                enabled: action == "on",
            })),
            "status" => {
                let settings = ui.snapshot.approval.settings(&scope);
                let enabled = match scope {
                    ApprovalScope::Agent(id) => ui.snapshot.approval.yolo(id),
                    ApprovalScope::Workspace => settings.and_then(|s| s.yolo).unwrap_or(false),
                };
                ui.message = format!(
                    "YOLO {} · {} · 本范围正则规则 {} 条",
                    if enabled { "开启" } else { "关闭" },
                    scope.label(),
                    settings.map_or(0, |s| s.rules.len())
                );
                Ok(None)
            }
            _ => Err(Error::InvalidArguments("/yolo只接受on、off或status".into())),
        };
    }
    let (scope, rest) = scope(ui, rest)?;
    let (action, tail) = word(&rest);
    match action {
        "add" => {
            let (tool, pattern) = word(tail);
            if tool.is_empty() || pattern.is_empty() {
                return Err(Error::InvalidArguments(
                    "/approve [--agent ID|--workspace] add TOOL REGEX".into(),
                ));
            }
            Ok(Some(Command::AddApprovalRule {
                scope,
                tool: tool.into(),
                pattern: pattern.into(),
            }))
        }
        "remove" => {
            let id = tail
                .parse()
                .map_err(|_| Error::InvalidArguments("remove需要规则数字ID".into()))?;
            Ok(Some(Command::RemoveApprovalRule { scope, id }))
        }
        "clear" if tail.is_empty() => Ok(Some(Command::ClearApprovalRules { scope })),
        "" | "list" if tail.is_empty() => {
            let settings = ui.snapshot.approval.settings(&scope);
            let document = format!(
                "自动授权 · {}\n{}",
                scope.label(),
                settings
                    .map(|s| s
                        .rules
                        .iter()
                        .map(|r| format!("#{} · {} · {}", r.id, r.tool, r.pattern))
                        .collect::<Vec<_>>()
                        .join("\n"))
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "无正则规则".into())
            );
            ui.approval_help(document)?;
            Ok(None)
        }
        _ => Err(Error::InvalidArguments(
            "/approve [--agent ID|--workspace] add TOOL REGEX | list | remove ID | clear".into(),
        )),
    }
}
