//! 所有者声明与便利 DTO 共用字段、文档、默认及严格 JSON 边界。
use super::Config;
use composition_config::Definition;
use magumu_run_controller::{
    Error, ToolExecutionMode,
    declarations::{AgentSettings, agent_schema},
};
use proptest::prelude::*;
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
    assert_eq!(fields.len(), 24);
    assert!(fields.contains_key("automatic_compression"));
    assert!(fields.contains_key("tool_execution"));
    assert!(fields.contains_key("thinking"));
    assert!(fields.contains_key("subagents"));
    assert!(fields.contains_key("external_agents"));
    assert!(fields.contains_key("capabilities"));
    assert!(fields.contains_key("default_role"));
    assert!(fields.contains_key("permissions"));
    assert!(fields.contains_key("resources"));
    assert!(fields.contains_key("summary"));
    assert!(fields.contains_key("compression_timeout_ms"));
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
fn automatic_compression_composes_by_name_in_owner_and_root_config() {
    let definition = Definition::typed::<AgentSettings>("agent")
        .unwrap()
        .compile()
        .unwrap();
    let mut document = agent_document();
    let settings = json!({"Reviewer": false, "Builder": true});
    document["automatic_compression"] = settings.clone();
    let owner: AgentSettings = definition.decode(document.clone()).unwrap();
    let root = Config::parse(&document.to_string()).unwrap();
    assert_eq!(owner.automatic_compression, root.automatic_compression);
    assert_eq!(
        serde_json::to_value(root).unwrap()["automatic_compression"],
        settings
    );

    for invalid in [Value::Null, json!({"Reviewer": "false"})] {
        document["automatic_compression"] = invalid;
        assert!(
            definition
                .decode::<AgentSettings>(document.clone())
                .is_err()
        );
        assert!(Config::parse(&document.to_string()).is_err());
    }
}

#[test]
fn unlimited_max_steps_matches_schema_and_root() {
    let definition = Definition::typed::<AgentSettings>("agent")
        .unwrap()
        .compile()
        .unwrap();
    let mut document = agent_document();
    document["max_steps"] = Value::Null;
    let owner: AgentSettings = definition.decode(document.clone()).unwrap();
    owner.validate().unwrap();
    assert_eq!(owner.max_steps, None);
    let root = Config::parse(&document.to_string()).unwrap();
    assert_eq!(root.max_steps, None);
    assert!(serde_json::to_value(root).unwrap()["max_steps"].is_null());
}

#[test]
fn max_per_model_omitted_or_null_is_unlimited_and_positive_is_limited() {
    let definition = Definition::typed::<AgentSettings>("agent")
        .unwrap()
        .compile()
        .unwrap();
    assert_eq!(AgentSettings::demo().max_per_model, None);
    for value in [None, Some(Value::Null), Some(json!(2))] {
        let expected = value.as_ref().and_then(Value::as_u64);
        let mut document = agent_document();
        if let Some(value) = value {
            document["max_per_model"] = value;
        }
        let owner: AgentSettings = definition.decode(document.clone()).unwrap();
        owner.validate().unwrap();
        let parsed = AgentSettings::parse(&document.to_string()).unwrap();
        let root = Config::parse(&document.to_string()).unwrap();
        let expected = expected.map(|limit| limit as usize);
        assert_eq!(owner.max_per_model, expected);
        assert_eq!(parsed.max_per_model, expected);
        assert_eq!(root.max_per_model, expected);
        assert_eq!(
            serde_json::to_value(root).unwrap()["max_per_model"],
            json!(expected)
        );
    }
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
        assert_eq!(value.tool_execution, ToolExecutionMode::Parallel);
        assert_eq!(value.compression_timeout_ms, Some(30_000));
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
        json!(demo.max_per_model)
    );
    assert_eq!(
        schema["properties"]["max_steps"]["default"],
        json!(demo.max_steps)
    );
    assert_eq!(
        schema["properties"]["tool_execution"]["default"],
        "parallel"
    );
    assert_eq!(
        schema["properties"]["compression_timeout_ms"]["default"],
        30_000
    );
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
    let mut settings: AgentSettings =
        serde_json::from_value(agent_document()).unwrap();
    settings.max_agents = 9;
    settings.apply(&mut config.agent);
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

#[test]
fn compression_timeout_null_is_unlimited_across_config_boundaries() {
    let mut document = agent_document();
    document["compression_timeout_ms"] = Value::Null;
    let definition = Definition::typed::<AgentSettings>("agent")
        .unwrap()
        .compile()
        .unwrap();
    let owner: AgentSettings = definition.decode(document.clone()).unwrap();
    let root = Config::parse(&document.to_string()).unwrap();
    assert_eq!(owner.compression_timeout_ms, None);
    assert_eq!(root.compression_timeout_ms, None);
    owner.validate().unwrap();
    let encoded = serde_json::to_value(owner).unwrap();
    assert!(encoded["compression_timeout_ms"].is_null());
}

#[test]
fn compression_timeout_integer_notation_matches_schema_and_parser() {
    let definition = Definition::typed::<AgentSettings>("agent")
        .unwrap()
        .compile()
        .unwrap();
    for text in ["30000.0", "3e4"] {
        let mut document = agent_document();
        document["compression_timeout_ms"] =
            serde_json::from_str(text).unwrap();
        definition.validate(&document).unwrap();
        let root = Config::parse(&document.to_string()).unwrap();
        let owner: AgentSettings = serde_json::from_value(document).unwrap();
        assert_eq!(root.compression_timeout_ms, Some(30_000));
        assert_eq!(owner.compression_timeout_ms, Some(30_000));
    }
}

#[test]
fn compression_timeout_invalid_inputs_match_schema_and_parser() {
    let definition = Definition::typed::<AgentSettings>("agent")
        .unwrap()
        .compile()
        .unwrap();
    for value in [
        json!(0),
        json!(-1),
        json!(1.5),
        json!("30000"),
        json!(true),
        json!([]),
        json!({}),
        serde_json::from_str::<Value>("18446744073709551616").unwrap(),
    ] {
        let mut document = agent_document();
        document["compression_timeout_ms"] = value;
        assert!(definition.validate(&document).is_err(), "{document}");
        assert!(Config::parse(&document.to_string()).is_err());
        assert!(serde_json::from_value::<AgentSettings>(document).is_err());
    }
    let mut settings = AgentSettings::demo();
    settings.compression_timeout_ms = Some(0);
    assert!(matches!(settings.validate(), Err(Error::Configuration(_))));
}

proptest::proptest! {
    #[test]
    fn tool_execution_valid_values_roundtrip_across_boundaries(
        sequential in any::<bool>(),
        role in "[a-z][a-z0-9_]{0,15}",
    ) {
        let mut document = agent_document();
        document["roles"][0]["name"] = json!(role);
        let (text, expected) = if sequential {
            ("sequential", ToolExecutionMode::Sequential)
        } else {
            ("parallel", ToolExecutionMode::Parallel)
        };
        document["tool_execution"] = json!(text);
        let definition = Definition::typed::<AgentSettings>("agent")
            .unwrap()
            .compile()
            .unwrap();
        let owner: AgentSettings = definition.decode(document.clone()).unwrap();
        let root = Config::parse(&document.to_string()).unwrap();
        prop_assert_eq!(owner.tool_execution, expected);
        prop_assert_eq!(root.tool_execution, expected);
        let encoded = serde_json::to_value(&owner).unwrap();
        prop_assert_eq!(
            encoded["tool_execution"].as_str(),
            Some(text)
        );
        document.as_object_mut().unwrap().remove("tool_execution");
        let default: AgentSettings = definition.decode(document.clone()).unwrap();
        prop_assert_eq!(default.tool_execution, ToolExecutionMode::Parallel);
        prop_assert_eq!(
            Config::parse(&document.to_string()).unwrap().tool_execution,
            ToolExecutionMode::Parallel
        );
    }

    #[test]
    fn tool_execution_invalid_values_rejected_across_boundaries(
        value in prop_oneof![
            Just(Value::Null),
            any::<bool>().prop_map(Value::from),
            any::<i64>().prop_map(Value::from),
            any::<String>()
                .prop_filter("unknown tool execution", |value| {
                    value != "parallel" && value != "sequential"
                })
                .prop_map(Value::from),
            prop::collection::vec(any::<bool>(), 0..4)
                .prop_map(|values| json!(values)),
            "[a-z]{1,12}".prop_map(|key| json!({key: true})),
        ],
        role in "[a-z][a-z0-9_]{0,15}",
    ) {
        let mut document = agent_document();
        document["roles"][0]["name"] = json!(role);
        document["tool_execution"] = value;
        let definition = Definition::typed::<AgentSettings>("agent")
            .unwrap()
            .compile()
            .unwrap();
        prop_assert!(definition.validate(&document).is_err());
        prop_assert!(Config::parse(&document.to_string()).is_err());
        prop_assert!(serde_json::from_value::<Config>(document.clone()).is_err());
        prop_assert!(serde_json::from_value::<AgentSettings>(document).is_err());
    }

    #[test]
    fn compression_timeout_platform_boundary(ms in proptest::num::u64::ANY) {
        let mut document = agent_document();
        document["compression_timeout_ms"] = json!(ms);
        let definition = Definition::typed::<AgentSettings>("agent")
            .unwrap()
            .compile()
            .unwrap();
        let valid = ms > 0 && std::time::Instant::now()
            .checked_add(std::time::Duration::from_millis(ms)).is_some();
        let schema_accepts = definition.validate(&document).is_ok();
        proptest::prop_assert_eq!(schema_accepts, valid);
        let parsed = Config::parse(&document.to_string());
        proptest::prop_assert_eq!(parsed.is_ok(), valid);
        let owner = serde_json::from_value::<AgentSettings>(document);
        proptest::prop_assert_eq!(owner.is_ok(), valid);
        if valid {
            proptest::prop_assert_eq!(
                parsed.unwrap().compression_timeout_ms,
                Some(ms)
            );
            proptest::prop_assert!(std::time::Instant::now()
                .checked_add(std::time::Duration::from_millis(ms))
                .is_some());
        }
    }
}
