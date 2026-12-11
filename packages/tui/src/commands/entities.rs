//! 权威业务快照的有界候选投影；不发RPC、不读取任务/会话正文
use crate::{Ui, command_syntax::Entity as E};
use magumu_session_api::{ApprovalScope, TaskState};
type Value = (E, String, String);
/// 刷新当前窗口需要的一个实体源，不复制完整Snapshot
pub(crate) fn refresh(ui: &mut Ui) {
    let Some(pane) = ui.pane_ref() else {
        return;
    };
    let Some(name) = pane.editor.text.split_whitespace().next() else {
        return;
    };
    let name = name.to_owned();
    if !name.starts_with('/') || !pane.editor.text.contains(char::is_whitespace)
    {
        return;
    }
    let agent = ui.focused_agent();
    let prefix = ui
        .commands
        .iter()
        .find(|command| command.name == name)
        .and_then(|command| {
            command.syntax.locate(&pane.editor.text, pane.editor.cursor)
        })
        .map(|context| context.prefix)
        .unwrap_or_default();
    let mut target = crate::command_syntax::tokenize(&pane.editor.text)
        .iter()
        .take(3)
        .map(|token| token.value.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    target.push('\0');
    target.push_str(&prefix);
    let key = (
        ui.content_generation,
        agent,
        target,
        ui.desktop.identity_cursor(),
    );
    if pane.completion.source_key.as_ref() == Some(&key) {
        return;
    }
    let mut values = vec![];
    agents(ui, &name, &prefix, &mut values);
    tasks(ui, &name, &prefix, &mut values);
    for role in ui
        .snapshot
        .roles
        .values()
        .filter(|role| role.name.starts_with(&prefix))
        .take(100)
    {
        values.push((E::Role, role.name.clone(), "角色".into()));
    }
    for interaction in ui
        .snapshot
        .interactions
        .values()
        .filter(|i| {
            !i.expired
                && i.answer.is_none()
                && i.id.to_string().starts_with(&prefix)
        })
        .take(100)
    {
        values.push((
            E::Interaction,
            interaction.id.to_string(),
            format!("请求 · agent #{}", interaction.agent),
        ));
    }
    // 指定 --agent 后使用该 agent 的实时角色，不能继续借当前窗口的角色筛选。
    let tokens =
        crate::command_syntax::tokenize(&ui.pane_ref().unwrap().editor.text);
    let tool_agent = if name == "/approve"
        && tokens.get(1).is_some_and(|token| token.value == "--agent")
    {
        tokens
            .get(2)
            .and_then(|token| token.value.parse().ok())
            .and_then(|id| ui.snapshot.agents.get(&id))
    } else {
        ui.agent()
    };
    let tool_role =
        tool_agent.and_then(|agent| ui.snapshot.roles.get(&agent.role));
    for tool in ui
        .snapshot
        .catalog
        .iter()
        .filter(|tool| {
            tool_role.is_some_and(|role| {
                ui.snapshot.tool_selections.get(&role.name).is_some_and(
                    |selection| {
                        role.allows(selection, &tool.name, &tool.permission)
                    },
                )
            }) && tool.name.starts_with(&prefix)
        })
        .take(100)
    {
        values.push((E::Tool, tool.name.clone(), "当前角色工具".into()));
    }
    for window in ui
        .desktop
        .windows()
        .filter(|window| window.id.0.to_string().starts_with(&prefix))
        .take(100)
    {
        values.push((
            E::Window,
            window.id.0.to_string(),
            format!("Window · Buffer #{}", window.buffer.0),
        ));
    }
    for buffer in ui
        .desktop
        .buffers()
        .filter(|buffer| buffer.id.0.to_string().starts_with(&prefix))
        .take(100)
    {
        values.push((E::Buffer, buffer.id.0.to_string(), buffer.title.clone()));
    }
    approval_rules(ui, &prefix, &mut values);
    let tokens =
        crate::command_syntax::tokenize(&ui.pane_ref().unwrap().editor.text);
    if name == "/answer"
        && tokens
            .get(1)
            .and_then(|token| token.value.parse().ok())
            .and_then(|id| ui.snapshot.interactions.get(&id))
            .is_some_and(|interaction| {
                !interaction.expired
                    && interaction.answer.is_none()
                    && matches!(
                        interaction.kind,
                        magumu_session_api::InteractionKind::Approval { .. }
                    )
            })
    {
        for value in ["allow", "deny"] {
            values.push((
                E::InteractionAnswer,
                value.into(),
                "批准回答".into(),
            ));
        }
    }
    let pane = ui.pane();
    pane.completion.values = values;
    pane.completion.source_key = Some(key);
}
fn agents(ui: &Ui, command: &str, prefix: &str, values: &mut Vec<Value>) {
    let retired = ui.pane_ref().is_some_and(|pane| {
        crate::state::agent_commands::includes_retired(&pane.editor.text)
    });
    for agent in ui
        .snapshot
        .agents
        .values()
        .chain(ui.snapshot.retired_agents.values().filter(|_| retired))
        .filter(|agent| agent.id.to_string().starts_with(prefix))
        .filter(|agent| match command {
            "/start" => !agent.enabled,
            "/stop" => agent.enabled,
            _ => true,
        })
        .take(100)
    {
        values.push((
            E::Agent,
            agent.id.to_string(),
            format!(
                "{} · {}",
                agent.name,
                if agent.enabled { "启用" } else { "停用" }
            ),
        ));
    }
}
fn tasks(ui: &Ui, command: &str, prefix: &str, values: &mut Vec<Value>) {
    for task in ui
        .snapshot
        .tasks
        .values()
        .filter(|task| task.id.to_string().starts_with(prefix))
        .filter(|task| match command {
            "/accept" | "/rework" => task.state == TaskState::AwaitingReview,
            "/resume" => task.state == TaskState::Paused,
            "/pause" => matches!(
                task.state,
                TaskState::Queued
                    | TaskState::Running
                    | TaskState::AwaitingInput
                    | TaskState::Blocked
            ),
            "/cancel" => !task.state.terminal(),
            "/assign" => matches!(
                task.state,
                TaskState::Unassigned
                    | TaskState::Paused
                    | TaskState::Failed
                    | TaskState::Interrupted
            ),
            _ => true,
        })
        .take(100)
    {
        values.push((
            E::Task,
            task.id.to_string(),
            format!("{} · {:?}", task.title, task.state),
        ));
    }
}
fn approval_rules(ui: &Ui, prefix: &str, values: &mut Vec<Value>) {
    let Some(pane) = ui.pane_ref() else {
        return;
    };
    let tokens = super::super::command_syntax::tokenize(&pane.editor.text);
    let mut scope = ui.focused_agent().map(ApprovalScope::Agent);
    if tokens.get(1).is_some_and(|t| t.value == "--workspace") {
        scope = Some(ApprovalScope::Workspace);
    } else if tokens.get(1).is_some_and(|t| t.value == "--agent") {
        scope = tokens
            .get(2)
            .and_then(|t| t.value.parse().ok())
            .map(ApprovalScope::Agent);
    }
    if let Some(settings) =
        scope.and_then(|scope| ui.snapshot.approval.settings(&scope))
    {
        for rule in settings
            .rules
            .iter()
            .filter(|rule| rule.id.to_string().starts_with(prefix))
            .take(100)
        {
            values.push((
                E::ApprovalRule,
                rule.id.to_string(),
                rule.tool.clone(),
            ));
        }
    }
}
