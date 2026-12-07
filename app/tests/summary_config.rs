//! 配置Schema与运行时共用任务路由字段和严格JSON解析。
use composition_config::Definition;
use magumu::configuration::Config;
use serde_json::json;

#[test]
fn summary_and_historian_are_optional_strict_owner_fields() {
    let definition = Definition::typed::<Config>("application")
        .unwrap()
        .compile()
        .unwrap();
    let base = serde_json::to_value(Config::demo()).unwrap();
    for name in ["summary", "historian"] {
        let mut document = base.clone();
        document[name] = json!({
            "model": "local/summary",
            "fallback": ["local/backup"],
            "thinking": "high"
        });
        definition.validate(&document).unwrap();
        let parsed = Config::parse(&document.to_string()).unwrap();
        let route = if name == "summary" {
            &parsed.summary
        } else {
            &parsed.historian
        };
        assert_eq!(
            route.candidates("local/current").unwrap(),
            ["local/summary", "local/backup"]
        );
        for invalid in [
            json!({"thinking": "unlimited"}),
            json!({"model": 3}),
            json!({"fallback": "local/backup"}),
            json!({"unknown": true}),
            json!({"fallback": ["a", "b", "c", "d", "e"]}),
        ] {
            document[name] = invalid;
            assert!(definition.validate(&document).is_err());
            assert!(Config::parse(&document.to_string()).is_err());
        }
    }
    let defaults = Config::demo();
    assert_eq!(defaults.summary.candidates("current").unwrap(), ["current"]);
    assert!(defaults.summary.thinking.is_none());
    assert!(!defaults.knowledge.enabled);
    for invalid in
        [json!({"fallback": ["same", "same"]}), json!({"model": " "})]
    {
        let mut document = base.clone();
        document["summary"] = invalid;
        assert!(Config::parse(&document.to_string()).is_err());
    }
}
