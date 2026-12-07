//! 原生UI的权限命令显示适配；解析和业务含义归权限组件。
use crate::Ui;
use magumu_session_api::{ApprovalScope, Command, Error, Result};

pub(crate) fn command(ui: &mut Ui, input: &str) -> Result<Option<Command>> {
    let (scope, mutation) = magumu_session_api::permission::commands::prepare(
        input,
        ui.agent().map(|agent| agent.id),
    )?;
    if let ApprovalScope::Agent(id) = scope
        && !ui.snapshot.agents.contains_key(&id)
    {
        return Err(Error::Unknown("agent".into()));
    }
    if mutation.is_some() {
        return Ok(mutation);
    }
    if input.split_whitespace().next() == Some("/yolo") {
        let enabled = match scope {
            ApprovalScope::Agent(id) => ui.snapshot.approval.yolo(id),
            ApprovalScope::Workspace => {
                ui.snapshot.approval.workspace.yolo.unwrap_or(false)
            }
        };
        ui.notify(
            crate::notifications::Level::Info,
            ui.translation.fields(
                "approval-summary",
                [
                    (
                        "enabled",
                        ui.translation.label(if enabled {
                            "enabled"
                        } else {
                            "disabled"
                        }),
                    ),
                    ("scope", scope_label(ui, &scope)),
                    (
                        "count",
                        ui.snapshot
                            .approval
                            .settings(&scope)
                            .map_or(0, |s| s.rules.len())
                            .to_string(),
                    ),
                ],
            ),
        );
        return Ok(None);
    }
    let rows = ui
        .snapshot
        .approval
        .settings(&scope)
        .into_iter()
        .flat_map(|s| &s.rules)
        .map(|rule| format!("#{} · {} · {}", rule.id, rule.tool, rule.pattern))
        .collect::<Vec<_>>()
        .join("\n");
    ui.approval_help(ui.translation.fields(
        "approval-rules",
        [
            ("scope", scope_label(ui, &scope)),
            (
                "rows",
                if rows.is_empty() {
                    ui.translation.label("approval-empty")
                } else {
                    rows
                },
            ),
        ],
    ))?;
    Ok(None)
}

fn scope_label(ui: &Ui, scope: &ApprovalScope) -> String {
    match scope {
        ApprovalScope::Agent(id) => format!("agent #{id}"),
        ApprovalScope::Workspace => ui.translation.label("workspace-scope"),
    }
}
