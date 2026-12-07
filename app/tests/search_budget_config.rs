//! 严格JSON入口验证项目共享账本，停用维护保持现有检索默认行为。
use magumu::configuration::Config;
use magumu_run_controller::Error;
use serde_json::{Value, json};

fn configuration() -> Value {
    let mut value: Value =
        serde_json::from_str(include_str!("../config.semantic.example.json"))
            .unwrap();
    let mut maintenance =
        serde_json::to_value(magumu_knowledge::MaintenanceConfig::default())
            .unwrap();
    maintenance["enabled"] = json!(true);
    maintenance["model"] = json!("local/chat");
    maintenance["window_money_micros"] = json!(0);
    maintenance["price_per_million_micros"] = json!(0);
    value["knowledge"] = maintenance;
    value
}

#[test]
fn enabled_producers_share_every_project_budget_dimension() {
    let value = configuration();
    Config::parse(&value.to_string()).unwrap();
    for field in ["window_ms", "window_tokens", "window_money_micros"] {
        // 两种语义能力同时改，确保检查的不是embedding/rerank相互一致而已。
        let mut different = value.clone();
        let current =
            different["retrieval"]["embedding"][field].as_u64().unwrap();
        for producer in ["embedding", "rerank"] {
            different["retrieval"][producer][field] = json!(current + 1);
        }
        assert!(
            matches!(
                Config::parse(&different.to_string()),
                Err(Error::Configuration(_))
            ),
            "{field}"
        );
        different["knowledge"]["enabled"] = json!(false);
        Config::parse(&different.to_string()).unwrap();
    }
    let mut unbounded = value;
    unbounded["knowledge"]["window_money_micros"] = Value::Null;
    assert!(Config::parse(&unbounded.to_string()).is_err());
}

#[test]
fn shared_budget_still_rejects_unknown_types_and_duplicate_keys() {
    let value = configuration();
    for invalid in [json!("65536"), json!(-1), Value::Null] {
        let mut wrong = value.clone();
        wrong["retrieval"]["embedding"]["window_tokens"] = invalid;
        assert!(Config::parse(&wrong.to_string()).is_err());
    }
    let mut wrong = value.clone();
    wrong["retrieval"]["embedding"]["project_budget"] = json!({});
    assert!(Config::parse(&wrong.to_string()).is_err());
    let duplicate = value.to_string().replacen(
        "\"window_tokens\":65536",
        "\"window_tokens\":65536,\"window_tokens\":65536",
        1,
    );
    assert!(Config::parse(&duplicate).is_err());
    let mut disabled = value;
    disabled["knowledge"]["enabled"] = json!(false);
    disabled["retrieval"] = json!({});
    Config::parse(&disabled.to_string()).unwrap();
}
