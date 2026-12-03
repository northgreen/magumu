//! 普通推理命令通过原语法和业务命令路径，查询仅改变界面消息。
use magumu_orchestration::{Agent, Command, Snapshot, thinking::Thinking};
use magumu_tui::Ui;

#[test]
fn thinking_commands_keep_agent_and_default_scopes_distinct() {
    let mut snapshot = Snapshot::default();
    snapshot.agents.insert(
        1,
        Agent {
            backend: None,
            id: 1,
            name: "fixture".into(),
            role: "reviewer".into(),
            model: "local/main".into(),
            workspace: std::env::current_dir().unwrap(),
            session: 2,
            current: None,
            queue: vec![],
            revision: 0,
            enabled: true,
        },
    );
    let mut ui = Ui::new(snapshot);
    assert!(matches!(
        ui.command("/thinking high".into()).unwrap(),
        Some(Command::SetThinking {
            agent: Some(1),
            thinking: Some(Thinking::High)
        })
    ));
    assert!(matches!(
        ui.command("/thinking default low".into()).unwrap(),
        Some(Command::SetThinking {
            agent: None,
            thinking: Some(Thinking::Low)
        })
    ));
    assert!(matches!(
        ui.command("/thinking inherit".into()).unwrap(),
        Some(Command::SetThinking {
            agent: Some(1),
            thinking: None
        })
    ));
    assert!(ui.command("/thinking default".into()).unwrap().is_none());
    assert!(ui.command("/thinking none".into()).is_err());
    assert!(ui.command("/thinking high extra".into()).is_err());
}
