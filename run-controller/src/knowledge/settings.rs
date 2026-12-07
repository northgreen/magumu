//! 启动边缘投影知识组件的配置；后台不持有应用或 Agent 聚合设置。
use crate::config::retrieval::RetrievalConfig;
use crate::{ProviderConfig, declarations::AgentSettings};
use std::collections::BTreeMap;

/// 知识维护与检索需要的启动输入，不包含角色、调度、主题或外部组件。
#[derive(Clone, Debug)]
pub struct KnowledgeSettings {
    /// 默认关闭的维护策略与持久费用限制。
    pub maintenance: magumu_knowledge::MaintenanceConfig,
    /// 显式检索、Git 档案与条件检查绑定。
    pub retrieval: RetrievalConfig,
    /// 仅保留检索引用的连接声明，凭据仍是环境变量引用。
    pub providers: Vec<ProviderConfig>,
    /// 已选择维护模型的真实输入/输出预算，不携带其他模型配置。
    pub model_budget: MaintenanceModelBudget,
    /// 各实际模型的预算，逐任务路由与fallback独立核对。
    pub model_budgets: BTreeMap<String, MaintenanceModelBudget>,
}

/// 维护请求在费用余额之外必须遵守的模型预算。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MaintenanceModelBudget {
    /// 维护模型上下文总容量；本地注入模型使用程序内测试预算。
    pub context_length: usize,
    /// 模型有效输出上限；未声明时使用程序内输出预留。
    pub output_limit: usize,
}

impl KnowledgeSettings {
    /// 装配前核对检索引用和共享费用窗口，不执行模型或条件检查。
    pub fn validate(&self) -> crate::Result<()> {
        self.retrieval.validate(&self.providers)?;
        self.retrieval.validate_project_budget(&self.maintenance)?;
        self.maintenance
            .validate()
            .map_err(|error| crate::Error::Configuration(error.to_string()))?;
        Ok(())
    }

    /// 在组合边缘选择模型预算和检索所需 Provider，不启动后台工作。
    pub fn new(
        maintenance: magumu_knowledge::MaintenanceConfig,
        agent: &AgentSettings,
    ) -> Self {
        let model = agent.providers.iter().find_map(|provider| {
            provider
                .models
                .iter()
                .find(|model| provider.model_id(model) == maintenance.model)
        });
        let model_budget = MaintenanceModelBudget {
            context_length: model
                .map_or(agent.context_limit, |m| m.context_length),
            output_limit: model
                .and_then(|m| m.output_limit())
                .unwrap_or(agent.output_reserve),
        };
        let providers = agent
            .providers
            .iter()
            .filter(|provider| {
                [&agent.retrieval.embedding, &agent.retrieval.rerank]
                    .into_iter()
                    .flatten()
                    .any(|model| model.provider == provider.name)
            })
            .cloned()
            .collect();
        Self {
            model_budgets: agent
                .providers
                .iter()
                .flat_map(|provider| {
                    provider.models.iter().map(move |model| {
                        (
                            provider.model_id(model),
                            MaintenanceModelBudget {
                                context_length: model.context_length,
                                output_limit: model
                                    .output_limit()
                                    .unwrap_or(agent.output_reserve),
                            },
                        )
                    })
                })
                .collect(),
            maintenance,
            retrieval: agent.retrieval.clone(),
            providers,
            model_budget,
        }
    }
}
