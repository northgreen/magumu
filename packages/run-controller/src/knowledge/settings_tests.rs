//! 知识边缘只冻结所选模型预算与检索引用，不保留全局配置。
use super::*;
use crate::declarations::AgentSettings;
use serde_json::json;

fn agent_settings() -> AgentSettings {
    let mut agent = AgentSettings::demo();
    agent.context_limit = 100_000;
    agent.output_reserve = 32;
    agent.providers = serde_json::from_value(json!([
        {
            "name": "selected",
            "adapter": "openai",
            "endpoint": "http://localhost:8000/v1",
            "models": [{
                "name": "chat",
                "model": "remote-chat",
                "context_length": 32768,
                "max_output_tokens": 2048,
                "output_reserve": 1024
            }]
        },
        {
            "name": "other",
            "adapter": "openai",
            "endpoint": "http://localhost:8001/v1",
            "models": [{
                "name": "chat",
                "model": "remote-chat",
                "context_length": 16384
            }]
        }
    ]))
    .unwrap();
    agent.validate().unwrap();
    agent
}

fn maintenance(model: &str) -> knowledge::MaintenanceConfig {
    knowledge::MaintenanceConfig {
        model: model.into(),
        ..Default::default()
    }
}

#[test]
fn selected_provider_budget_does_not_use_local_test_reserve() {
    let mut agent = agent_settings();
    let settings = KnowledgeSettings::new(maintenance("selected/chat"), &agent);
    assert_eq!(
        settings.model_budget,
        MaintenanceModelBudget {
            context_length: 32768,
            output_limit: 2048,
        }
    );
    assert!(settings.providers.is_empty(), "维护不持有 Provider 连接");
    agent.providers[0].models[0].output_limit = Some(1024);
    let settings = KnowledgeSettings::new(maintenance("selected/chat"), &agent);
    assert_eq!(settings.model_budget.output_limit, 1024);
    assert_eq!(settings.model_budget.context_length, 32768);
}

#[test]
fn local_and_unspecified_provider_output_keep_original_fallback() {
    let agent = agent_settings();
    let settings = KnowledgeSettings::new(maintenance("injected"), &agent);
    assert_eq!(
        settings.model_budget,
        MaintenanceModelBudget {
            context_length: 100_000,
            output_limit: 32,
        }
    );
    let settings = KnowledgeSettings::new(maintenance("other/chat"), &agent);
    assert_eq!(
        settings.model_budget,
        MaintenanceModelBudget {
            context_length: 16384,
            output_limit: 32,
        }
    );
}

#[test]
fn retrieval_projection_filters_connections_and_keeps_shared_budget_check() {
    let document: serde_json::Value = serde_json::from_str(include_str!(
        "../../../app/config.semantic.example.json"
    ))
    .unwrap();
    let mut agent = AgentSettings::demo();
    agent.providers =
        serde_json::from_value(document["providers"].clone()).unwrap();
    agent.retrieval =
        serde_json::from_value(document["retrieval"].clone()).unwrap();
    agent.providers.extend(agent_settings().providers);
    let mut settings = KnowledgeSettings::new(Default::default(), &agent);
    assert_eq!(settings.providers.len(), 1);
    assert_eq!(settings.providers[0].name, "local");
    settings.validate().unwrap();
    settings.maintenance.enabled = true;
    settings.maintenance.model = "local/chat".into();
    // 默认维护的费用限制不同于示例；开启后必须拒绝独立费用权威。
    assert!(settings.validate().is_err());
    settings.maintenance.enabled = false;
    settings.validate().unwrap();
    settings.providers.clear();
    assert!(settings.validate().is_err());
}
