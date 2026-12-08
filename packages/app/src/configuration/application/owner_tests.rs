//! Independent incident inputs exercise the application boundary
//! and owner catalog.
use super::Config;
use crate::configuration::Catalog;
use composition_config::{Definition, ParsedDocument};
use proptest::prelude::*;

const INCIDENT: &str = r#"{
    // All optional owners were accepted by Catalog and rejected by Config.
    "$schema": "https://example.invalid/2026/config.schema.json",
    "roles": [{"name":"reader","system_prompt":"Read only","tools":[]}],
    "providers": [],
    "clipboard": {"osc52":true},
    "images": {"protocol":"disabled","cache_bytes":1048576,
        "preview_pixels":4096,"probe_timeout_ms":1},
    "terminal": {"enabled":false,"argv":["/bin/sh"],
        "scrollback":10000,"max_sessions":16},
    "documents": {"optional_formats":false},
    "localization": {"language":"en-US","resources":[{
        "namespace":"ui","language":"en-US","path":"locale.ftl"}]},
    "external_editor": {"argv":["editor","--wait"]},
    "mcp": {"servers":{"local":{"enabled":false,"connection":{
        "transport":"stdio","settings":{
            "command":"server","directory":"/tmp"}}}}},
    "skills": {"paths":["extra-skills"]},
}"#;

fn assert_contract(text: &str, accepted: bool) {
    let catalog = Catalog::builtin().unwrap().compile().unwrap();
    let schema = Definition::typed::<Config>("application")
        .unwrap()
        .compile()
        .unwrap();
    let document = ParsedDocument::parse(text);
    let catalog_accepts = document
        .as_ref()
        .is_ok_and(|parsed| catalog.validate(parsed.value()).is_ok());
    let schema_accepts = document
        .as_ref()
        .is_ok_and(|parsed| schema.validate(parsed.value()).is_ok());
    assert_eq!(catalog_accepts, accepted, "Catalog: {text}");
    assert_eq!(schema_accepts, accepted, "Config schema: {text}");
    let result = Config::parse(text);
    assert_eq!(result.is_ok(), accepted, "Config: {text}: {result:?}");
}

#[test]
fn complete_catalog_incident_is_accepted_by_application() {
    assert_contract(INCIDENT, true);
    let config = Config::parse(INCIDENT).unwrap();
    assert!(config.clipboard.osc52);
    assert_eq!(config.images.preview_pixels, 4096);
    assert_eq!(config.terminal.max_sessions, 16);
    assert!(!config.documents.optional_formats);
    assert_eq!(config.localization.resources[0].namespace, "ui");
    assert_eq!(config.external_editor.argv, ["editor", "--wait"]);
    assert!(config.mcp.servers.contains_key("local"));
    assert_eq!(config.skills.paths[0], std::path::Path::new("extra-skills"));
}

#[test]
fn owner_aggregate_has_exactly_the_catalog_root_fields() {
    let catalog = Catalog::builtin().unwrap().compile().unwrap();
    let schema = Definition::typed::<Config>("application").unwrap();
    let schema = schema.schema.into_json().unwrap();
    let fields = |value: &serde_json::Value| {
        value["properties"]
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect::<std::collections::BTreeSet<_>>()
    };
    assert_eq!(fields(catalog.schema()), fields(&schema));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(16))]
    #[test]
    fn notification_modes_share_owner_catalog_and_root(
        index in 0usize..3, invalid in "[A-Z][a-z]{1,20}",
    ) {
        use magumu_tui::configuration::{
            DesktopNotificationPolicy, NotificationSettings,
        };
        let mode = ["always", "never", "unfocused"][index];
        let mut document: serde_json::Value =
            ParsedDocument::parse(INCIDENT).unwrap().into_value();
        document["notifications"] = serde_json::json!({"desktop":mode});
        assert_contract(&document.to_string(), true);
        let owner = Definition::typed::<NotificationSettings>("notifications")
            .unwrap().compile().unwrap();
        let decoded: NotificationSettings =
            owner.decode(document["notifications"].clone()).unwrap();
        let root = Config::parse(&document.to_string()).unwrap();
        prop_assert_eq!(root.notifications, decoded);
        let defaults: NotificationSettings =
            owner.decode(serde_json::json!({})).unwrap();
        prop_assert_eq!(defaults.desktop, DesktopNotificationPolicy::Always);
        prop_assert_eq!(owner.schema()["properties"]["desktop"]["default"].clone(),
            serde_json::json!("always"));
        for value in [serde_json::json!(invalid), serde_json::json!(null),
            serde_json::json!(true)] {
            document["notifications"]["desktop"] = value;
            assert_contract(&document.to_string(), false);
        }
    }
}

#[test]
fn every_added_owner_rejects_null_unknown_and_version() {
    for owner in [
        "clipboard",
        "notifications",
        "images",
        "terminal",
        "documents",
        "localization",
        "external_editor",
        "mcp",
        "skills",
    ] {
        for value in ["null", r#"{"unknown":true}"#, r#"{"version":1}"#] {
            let text = format!(
                r#"{{"roles":[{{"name":"reader",
                    "system_prompt":"Read only","tools":[]}}],
                    "providers":[],"{owner}":{value}}}"#
            );
            assert_contract(&text, false);
            let error = Config::parse(&text).unwrap_err().to_string();
            assert!(error.contains(owner), "{owner}: {error}");
        }
    }
    for text in [
        INCIDENT.replace("\"osc52\":true", "\"osc52\":true,\"osc52\":false"),
        INCIDENT.replace(
            "\"namespace\":\"ui\"",
            "\"namespace\":\"ui\",\"namespace\":\"other\"",
        ),
        INCIDENT.replace(
            "\"directory\":\"/tmp\"",
            "\"directory\":\"/tmp\",\"directory\":\"/other\"",
        ),
        INCIDENT.replace("\"roles\":", "\"version\":1,\"roles\":"),
        INCIDENT.replace("\"roles\":", "\"unknown\":true,\"roles\":"),
        INCIDENT.replace("\"roles\":", "\"skills\":{},\"roles\":"),
        INCIDENT
            .replace("\"optional_formats\":false", "\"optional_formats\":null"),
        INCIDENT.replace("\"probe_timeout_ms\":1", "\"probe_timeout_ms\":151"),
        INCIDENT.replace("\"paths\":[\"extra-skills\"]", "\"paths\":[\"\"]"),
        INCIDENT
            .replace("\"namespace\":\"ui\"", "\"namespace\":\"bad namespace\""),
        INCIDENT.replace(
            "\"directory\":\"/tmp\"",
            "\"directory\":\"/tmp\",\"unknown\":true",
        ),
    ] {
        assert_contract(&text, false);
    }
    for reference in ["null", "1", "\"\""] {
        let text = INCIDENT.replace(
            "\"https://example.invalid/2026/config.schema.json\"",
            reference,
        );
        assert_contract(&text, false);
    }
}

#[test]
fn load_resolves_added_owner_paths_using_the_declaring_file() {
    let root = tempfile::tempdir().unwrap();
    let directory = root.path().join("config space");
    std::fs::create_dir(&directory).unwrap();
    let source = directory.join("config.jsonc");
    std::fs::write(&source, INCIDENT).unwrap();
    let config = Config::load(&source).unwrap();
    assert_eq!(config.skills.paths[0], directory.join("extra-skills"));
    assert_eq!(
        config.localization.resources[0].path,
        directory.join("locale.ftl")
    );
    assert_eq!(config.external_editor.argv, ["editor", "--wait"]);
    assert!(config.mcp.servers.contains_key("local"));
    std::fs::write(
        &source,
        INCIDENT.replace("\"osc52\":true", "\"osc52\":true,\"osc52\":false"),
    )
    .unwrap();
    assert!(Config::load(&source).is_err());
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]
    #[test]
    fn independent_owner_limits_match_all_three_boundaries(
        cache in prop_oneof![
            Just(0usize), Just(1048575),
            1048576usize..=67108864, Just(67108865)
        ],
        pixels in prop_oneof![Just(4095u32), 4096u32..=1048576, Just(1048577)],
        timeout in 0u16..=151,
        sessions in 0usize..=17,
        osc52 in any::<bool>(),
    ) {
        let text = format!(r#"{{
            "roles":[{{"name":"reader",
                "system_prompt":"Read only","tools":[]}}],
            "providers":[], "clipboard":{{"osc52":{osc52}}},
            "images":{{"protocol":"kitty","cache_bytes":{cache},
                "preview_pixels":{pixels},"probe_timeout_ms":{timeout}}},
            "terminal":{{"enabled":false,"max_sessions":{sessions}}},
            "documents":{{"optional_formats":true}},
            "localization":{{"language":"zh-CN"}},
            "external_editor":{{"argv":["editor"]}}, "mcp":{{"servers":{{}}}},
            "skills":{{"paths":["relative-skills"]}},
        }}"#);
        let accepted = (1048576..=67108864).contains(&cache)
            && (4096..=1048576).contains(&pixels)
            && (1..=150).contains(&timeout)
            && (1..=16).contains(&sessions);
        assert_contract(&text, accepted);
    }
}
