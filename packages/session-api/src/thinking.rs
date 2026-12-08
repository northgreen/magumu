//! 普通 agent 推理设置；请求冻结与后台 TaskModel 策略分离。
use crate::{Error, Id, Result, Snapshot};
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
