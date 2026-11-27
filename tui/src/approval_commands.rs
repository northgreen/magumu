//! 批准命令共享语法及UTF-8范围；正则从RawTail原样读取，不做引号解码
use crate::{Ui, command_syntax::ParsedCommand};
use magumu_agent::{ApprovalScope, Command, Error, Result};
fn value<'a>(parsed: &'a ParsedCommand, id: &str) -> Option<&'a str> {
    parsed
        .arguments
        .iter()
        .find(|arg| arg.id == id)
        .map(|arg| arg.value.as_str())
}
fn scope(ui: &Ui, parsed: &ParsedCommand) -> Result<ApprovalScope> {
    if value(parsed, "--workspace").is_some() {
        return Ok(ApprovalScope::Workspace);
    }
    let id = if let Some(id) = value(parsed, "agentID") {
        id.parse()
            .map_err(|_| Error::InvalidArguments("--agent需要数字ID".into()))?
    } else {
        ui.agent()
            .ok_or_else(|| Error::Unknown("当前agent".into()))?
            .id
    };
    if !ui.snapshot.agents.contains_key(&id) {
        return Err(Error::Unknown("agent".into()));
    }
    Ok(ApprovalScope::Agent(id))
}
pub(crate) fn command(ui: &mut Ui, input: &str) -> Result<Option<Command>> {
    let name = input.split_whitespace().next().unwrap_or("");
    let syntax = crate::commands::builtin_syntax(name)
        .ok_or_else(|| Error::InvalidArguments("未知批准命令".into()))?;
    let parsed = syntax.parse(input).map_err(Error::InvalidArguments)?;
    let scope = scope(ui, &parsed)?;
    if name == "/yolo" {
        return yolo(ui, &parsed, scope);
    }
    if value(&parsed, "add").is_some() {
        return Ok(Some(Command::AddApprovalRule {
            scope,
            tool: value(&parsed, "TOOL").unwrap().into(),
            pattern: value(&parsed, "REGEX").unwrap().into(),
        }));
    }
    if value(&parsed, "remove").is_some() {
        let id = value(&parsed, "规则ID")
            .unwrap()
            .parse()
            .map_err(|_| Error::InvalidArguments("remove需要规则数字ID".into()))?;
        return Ok(Some(Command::RemoveApprovalRule { scope, id }));
    }
    if value(&parsed, "clear").is_some() {
        return Ok(Some(Command::ClearApprovalRules { scope }));
    }
    show_rules(ui, &scope)?;
    Ok(None)
}
fn yolo(ui: &mut Ui, parsed: &ParsedCommand, scope: ApprovalScope) -> Result<Option<Command>> {
    match value(parsed, "状态").unwrap_or("status") {
        "on" | "off" => Ok(Some(Command::SetYolo {
            scope,
            enabled: value(parsed, "状态") == Some("on"),
        })),
        _ => {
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
    }
}
fn show_rules(ui: &mut Ui, scope: &ApprovalScope) -> Result<()> {
    let rules = ui
        .snapshot
        .approval
        .settings(scope)
        .map(|settings| {
            settings
                .rules
                .iter()
                .map(|rule| format!("#{} · {} · {}", rule.id, rule.tool, rule.pattern))
                .collect::<Vec<_>>()
                .join("\n")
        })
        .filter(|rules| !rules.is_empty())
        .unwrap_or_else(|| "无正则规则".into());
    ui.approval_help(format!("自动授权 · {}\n{rules}", scope.label()))
}
