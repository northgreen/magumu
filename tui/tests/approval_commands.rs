use magumu_orchestration::*;
use magumu_tui::Ui;
fn ui() -> Ui {
    let mut s = Snapshot::default();
    s.agents.insert(
        2,
        Agent {
            backend: None,
            id: 2,
            name: "two".into(),
            role: "implementer".into(),
            model: "demo".into(),
            workspace: ".".into(),
            session: 1,
            current: None,
            queue: vec![],
            revision: 0,
            enabled: true,
        },
    );
    s.sessions.insert(
        1,
        Session {
            recovery: magumu_orchestration::RecoveryState::default(),
            id: 1,
            messages: vec![],
            summaries: vec![],
            context_tokens: 0,
            context_revision: 0,
        },
    );
    Ui::new(s)
}
#[test]
fn slash_defaults_to_current_agent_and_supports_explicit_scopes_and_raw_regex()
{
    let mut ui = ui();
    assert!(matches!(
        ui.command("/yolo on".into()).unwrap(),
        Some(Command::SetYolo {
            scope: ApprovalScope::Agent(2),
            enabled: true
        })
    ));
    assert!(matches!(
        ui.command("/yolo off --workspace".into()).unwrap(),
        Some(Command::SetYolo {
            scope: ApprovalScope::Workspace,
            enabled: false
        })
    ));
    assert!(matches!(
        ui.command("/yolo on --agent 2".into()).unwrap(),
        Some(Command::SetYolo {
            scope: ApprovalScope::Agent(2),
            enabled: true
        })
    ));
    let regex = r#"^\{"args":\["--version"\],"program":"cargo"\}$"#;
    let command = ui
        .command(format!("/approve --agent 2 add process.exec {regex}"))
        .unwrap();
    assert!(matches!(
        command,
        Some(Command::AddApprovalRule {
            scope: ApprovalScope::Agent(2), tool, pattern,
        }) if tool == "process.exec" && pattern == regex
    ));
    assert!(matches!(
        ui.command("/approve --workspace clear".into()).unwrap(),
        Some(Command::ClearApprovalRules {
            scope: ApprovalScope::Workspace
        })
    ));
    assert!(ui.command("/yolo status".into()).unwrap().is_none());
}
#[test]
fn malformed_scope_commands_do_not_silently_broaden_authority() {
    let mut ui = ui();
    for text in [
        "/yolo on --agent 99",
        "/yolo on extra",
        "/yolo toggle",
        "/yolo on --workspace extra",
        "/approve add fs.patch",
        "/approve --agent nope list",
        "/approve remove nope",
        "/approve clear extra",
        "/approve --workspace --agent 2 list",
    ] {
        assert!(ui.command(text.into()).is_err(), "{text}");
    }
}
