//! 模型目录的有限推理等级，与内核请求选项显式对应。
use crate::{Error, Result};
use magumu_agent::model::Thinking;
use serde::{Deserialize, Serialize};

#[derive(
    Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum ThinkingMetadata {
    Off,
    Minimal,
    Low,
    Medium,
    High,
}
impl ThinkingMetadata {
    pub fn effort(&self) -> &'static str {
        match self {
            Self::Off => "none",
            Self::Minimal => "minimal",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
        }
    }
    /// Adaptive沿模型参数继承；预算请求需要专门的Adapter支持。
    pub fn from_core(thinking: &Thinking) -> Result<Option<Self>> {
        Ok(match thinking {
            Thinking::Adaptive => None,
            Thinking::Off => Some(Self::Off),
            Thinking::Level(level) => Some(match level.as_str() {
                "minimal" => Self::Minimal,
                "low" => Self::Low,
                "medium" => Self::Medium,
                "high" => Self::High,
                _ => {
                    return Err(Error::InvalidArguments(
                        "模型推理等级无效".into(),
                    ));
                }
            }),
            Thinking::Budget(_) => {
                return Err(Error::InvalidArguments(
                    "当前HTTP Adapter仅支持显式推理等级".into(),
                ));
            }
        })
    }
    pub fn into_core(self) -> Thinking {
        match self {
            Self::Off => Thinking::Off,
            other => Thinking::Level(other.effort().into()),
        }
    }
}
