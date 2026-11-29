//! 所有者声明与便利 DTO 共用字段、文档、默认及严格 JSON 边界。
use super::{
    Config,
    declarations::{AgentSettings, agent_schema},
};
use composition_config::Definition;
use serde_json::{Value, json};

fn agent_document() -> Value {
    json!({
        "roles": [{
            "name": "reader",
            "system_prompt": "只读规则",
            "tools": []
        }],
        "providers": []
    })
}

#[test]
fn owner_schema_and_flattened_root_share_every_field_annotation() {
    let owner = agent_schema();
    let root = Definition::typed::<Config>("application").unwrap();
    let root = root.schema.into_json().unwrap();
    let fields = owner["properties"].as_object().unwrap();
    assert_eq!(fields.len(), 20);
    assert!(fields.contains_key("thinking"));
    assert!(fields.contains_key("subagents"));
    assert!(fields.contains_key("external_agents"));
    assert!(fields.contains_key("capabilities"));
    assert!(fields.contains_key("default_role"));
    assert!(fields.contains_key("permissions"));
    assert!(fields.contains_key("resources"));
    assert!(fields.contains_key("summary"));
    assert!(fields.contains_key("historian"));
    for (name, schema) in fields {
        assert_eq!(&root["properties"][name], schema, "{name}");
    }
    for schema in [&owner, &root] {
        assert_eq!(schema["additionalProperties"], false);
        for name in ["context_limit", "output_reserve", "agent"] {
            assert!(schema["properties"].get(name).is_none(), "{name}");
        }
    }
    Definition::typed::<AgentSettings>("agent")
        .unwrap()
        .compile()
        .unwrap();
}

#[test]
fn owner_serde_and_schema_defaults_match_demo_and_root() {
    let definition = Definition::typed::<AgentSettings>("agent")
        .unwrap()
        .compile()
        .unwrap();
    let owner: AgentSettings = definition.decode(agent_document()).unwrap();
    owner.validate().unwrap();
    let demo = AgentSettings::demo();
    let document = agent_document();
    let root = Config::parse(&document.to_string()).unwrap();
    for value in [&owner, &root.agent] {
        assert_eq!(value.max_agents, demo.max_agents);
        assert_eq!(value.max_per_model, demo.max_per_model);
        assert_eq!(value.max_steps, demo.max_steps);
        assert_eq!(value.context_limit, demo.context_limit);
        assert_eq!(value.output_reserve, demo.output_reserve);
        assert!(value.tool_retention.is_empty());
        assert!(value.lua_tools.is_empty());
    }
    let schema = definition.schema();
    assert_eq!(
        schema["properties"]["max_agents"]["default"],
        demo.max_agents
    );
    assert_eq!(
        schema["properties"]["max_per_model"]["default"],
        demo.max_per_model
    );
    assert_eq!(schema["properties"]["max_steps"]["default"], demo.max_steps);
}

#[test]
fn owner_rejects_other_components_and_disk_test_budgets() {
    let definition = Definition::typed::<AgentSettings>("agent")
        .unwrap()
        .compile()
        .unwrap();
    for (name, value) in [
        ("theme", json!({})),
        ("knowledge", json!({})),
        ("components", json!([])),
        ("version", json!(2)),
        ("context_limit", json!(32768)),
        ("output_reserve", json!(4096)),
    ] {
        let mut document = agent_document();
        document[name] = value;
        assert!(definition.validate(&document).is_err(), "{name}");
        assert!(
            serde_json::from_value::<AgentSettings>(document).is_err(),
            "{name}"
        );
    }
    for (name, value) in [
        ("roles", json!([])),
        ("max_steps", json!(0)),
        ("max_agents", json!(0)),
        ("max_per_model", json!(0)),
    ] {
        let mut document = agent_document();
        document[name] = value;
        assert!(definition.validate(&document).is_err(), "{name}");
        let settings: AgentSettings = serde_json::from_value(document).unwrap();
        assert!(settings.validate().is_err(), "{name}");
    }
}

#[test]
fn reader_apply_preserves_injected_budgets_and_other_owners() {
    let mut config = Config::demo();
    config.context_limit = 65536;
    config.output_reserve = 2048;
    config.knowledge.schedule_ms = 77;
    config.theme.theme = "dark".into();
    let mut settings: AgentSettings = serde_json::from_value(agent_document()).unwrap();
    settings.max_agents = 9;
    settings.apply(&mut config);
    assert_eq!(config.max_agents, 9);
    assert_eq!(config.agent.max_agents, 9);
    config.max_agents = 3;
    assert_eq!(config.agent.max_agents, 3);
    assert_eq!(config.context_limit, 65536);
    assert_eq!(config.output_reserve, 2048);
    assert_eq!(config.knowledge.schedule_ms, 77);
    assert_eq!(config.theme.theme, "dark");
    assert_eq!(config.roles[0].name, "reader");
    let encoded = serde_json::to_value(&config).unwrap();
    assert_eq!(encoded["max_agents"], 3);
    for name in ["context_limit", "output_reserve", "agent"] {
        assert!(encoded.get(name).is_none(), "{name}");
    }
}

#[test]
fn flattened_root_keeps_duplicate_unknown_and_skip_rejection() {
    let text = r#"{"roles":[{
        "name":"reader","system_prompt":"规则","tools":[]
    }],"providers":[],"max_steps":1,"max_steps":2}"#;
    assert!(Config::parse_document(text).is_err());
    assert!(Config::parse(text).is_err());
    assert!(serde_json::from_str::<Config>(text).is_err());
    for name in [
        "unknown",
        "version",
        "agent",
        "context_limit",
        "output_reserve",
    ] {
        let mut document = agent_document();
        document[name] = json!(1);
        assert!(Config::parse(&document.to_string()).is_err(), "{name}");
        assert!(
            serde_json::from_value::<Config>(document).is_err(),
            "{name}"
        );
    }
}
