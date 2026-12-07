//! 外部Agent配置严格边界和公开ComponentValue契约。
use composition_compat::{ComponentValue, ExportObject};
use magumu_run_controller::module_capabilities::coordinator::{
    Coordinator, CoordinatorSession,
};
use magumu_run_controller::{Agent, AgentSettings, Command, Snapshot};
use std::collections::BTreeMap;

#[test]
fn external_settings_are_strict_and_keep_credentials_as_references() {
    let mut document = serde_json::to_value(AgentSettings::demo()).unwrap();
    document["external_agents"] = serde_json::json!({"example": {
        "program": std::env::current_exe().unwrap(), "args": ["--stdio"],
        "env": {"API_TOKEN": "EXAMPLE_API_TOKEN"},
    }});
    let parse =
        |value: &serde_json::Value| AgentSettings::parse(&value.to_string());
    assert!(parse(&document).is_ok());
    for change in [
        serde_json::json!({"program": "relative"}),
        serde_json::json!({"program": "/absolute", "unknown": true}),
        serde_json::json!({"program": "/absolute", "args": null}),
        serde_json::json!({"program": "/absolute", "env": {"A=B": "KEY"}}),
    ] {
        document["external_agents"]["example"] = change;
        assert!(parse(&document).is_err());
    }
}

#[test]
fn external_agent_command_and_snapshot_use_upgraded_nominal_types() {
    let command = Command::CreateExternalAgent {
        name: "external".into(),
        role: "reader".into(),
        backend: "stdio".into(),
        workspace: "/workspace".into(),
    };
    assert!(
        matches!(Command::from_value(command.into_value().unwrap()).unwrap(),
        Command::CreateExternalAgent { backend, .. } if backend == "stdio")
    );
    let mut types = BTreeMap::new();
    Command::shape(&mut types);
    Agent::shape(&mut types);
    Snapshot::shape(&mut types);
    for name in ["agent.command/v9", "agent.agent/v2", "agent.snapshot/v6"] {
        assert!(types.contains_key(name), "{name}");
        // 两层ACP协调器能力须同步携带当前完整DTO Shape。
        for contract in
            [Coordinator::contract(), CoordinatorSession::contract()]
        {
            assert_eq!(contract.types.get(name), types.get(name), "{name}");
        }
    }
    assert_eq!(
        magumu_run_controller::components::coordinator::INTERFACE,
        "agent.coordinator/v5"
    );
    assert_eq!(Coordinator::contract().interface.major, 2);
    assert_eq!(CoordinatorSession::contract().interface.major, 2);
    let acp = magumu_acp_protocol::Acp::contract();
    assert_eq!(acp.interface.key(), "agent.acp/v2");
    let serve = acp.methods.get("serve").unwrap();
    assert!(serve.arguments.iter().any(|argument| {
        matches!(argument, composition_compat::Shape::Object(id)
            if id.key() == "agent.module_coordinator_session/v2")
    }));
}
