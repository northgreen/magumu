//! 普通 agent 推理设置；请求冻结与后台 TaskModel 策略分离。
use crate::{Error, Id, ModelConfig, Result, Snapshot};
pub use magumu_knowledge::Thinking;

/// 严格命令值；供应商参数 none 仅由 Adapter 映射，用户命令统一使用 off。
pub fn parse(value: &str) -> Result<Thinking> {
    match value {
        "off" => Ok(Thinking::Off),
        "minimal" => Ok(Thinking::Minimal),
        "low" => Ok(Thinking::Low),
        "medium" => Ok(Thinking::Medium),
        "high" => Ok(Thinking::High),
        _ => Err(Error::InvalidArguments(
            "推理等级须为 off/minimal/low/medium/high".into(),
        )),
    }
}

/// 终端与审计使用的固定等级名，区别于供应商的 none 参数。
pub fn name(thinking: &Thinking) -> &'static str {
    if matches!(thinking, Thinking::Off) {
        "off"
    } else {
        thinking.effort()
    }
}

/// 根据单 agent 显式覆盖或普通默认值读取下一请求的推理策略。
pub fn effective(snapshot: &Snapshot, agent: Id) -> Option<Thinking> {
    snapshot
        .agent_thinking
        .get(&agent)
        .cloned()
        .or_else(|| snapshot.thinking.clone())
}

/// 模型能力必须明确声明目标等级；未知能力与未知等级都以明确类型拒绝。
pub fn validate_model(model: &ModelConfig, thinking: &Thinking) -> Result<()> {
    if model
        .thinking_levels
        .as_ref()
        .is_some_and(|levels| levels.contains(thinking))
    {
        return Ok(());
    }
    Err(Error::ThinkingUnsupported {
        model: model.name.clone(),
        level: thinking.clone(),
    })
}

impl crate::coordinator::Engine {
    pub(crate) fn set_thinking(
        &mut self,
        agent: Option<Id>,
        thinking: Option<Thinking>,
    ) -> Result<Id> {
        if let Some(agent) = agent {
            let owner = self
                .snapshot
                .agents
                .get(&agent)
                .ok_or_else(|| Error::Unknown("agent".into()))?;
            if let Some(thinking) = &thinking {
                self.validate_thinking(&owner.model, thinking)?;
            }
            match thinking {
                Some(thinking) => {
                    self.snapshot.agent_thinking.insert(agent, thinking);
                }
                None => {
                    self.snapshot.agent_thinking.remove(&agent);
                }
            }
        } else {
            self.snapshot.thinking = thinking;
        }
        self.publish(crate::EventKind::Changed);
        Ok(agent.unwrap_or(0))
    }

    pub(crate) fn validate_thinking(
        &self,
        model: &str,
        thinking: &Thinking,
    ) -> Result<()> {
        let config = self
            .config
            .providers
            .iter()
            .find_map(|provider| {
                provider
                    .models
                    .iter()
                    .find(|entry| provider.model_id(entry) == model)
            })
            .ok_or_else(|| Error::ThinkingUnsupported {
                model: model.into(),
                level: thinking.clone(),
            })?;
        validate_model(config, thinking)
    }
}
