//! 应用示例通过完整配置边界核对检索声明。
use magumu::configuration::Config;

#[test]
fn retrieval_configuration_and_runnable_example_are_strict() {
    let text = include_str!("../config.semantic.example.json");
    let config = Config::parse(text).unwrap();
    assert!(config.retrieval.embedding.is_some());
    let mut value: serde_json::Value = serde_json::from_str(text).unwrap();
    for key in [
        "extra",
        "dimensions",
        "timeout_ms",
        "generation",
        "endpoint",
    ] {
        let previous = value["retrieval"]["embedding"][key].clone();
        value["retrieval"]["embedding"][key] = match key {
            "endpoint" => {
                serde_json::json!("http://unapproved.invalid/embedding")
            }
            _ => serde_json::json!(0),
        };
        assert!(Config::parse(&value.to_string()).is_err(), "{key}");
        if previous.is_null() {
            value["retrieval"]["embedding"]
                .as_object_mut()
                .unwrap()
                .remove(key);
        } else {
            value["retrieval"]["embedding"][key] = previous;
        }
    }
    let settings = magumu_run_controller::AgentSettings::demo();
    assert!(settings.retrieval.embedding.is_none());
    assert!(settings.retrieval.rerank.is_none());
    assert!(settings.retrieval.git.is_none());
}
