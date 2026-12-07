//! 模型目录的有限推理等级，与内核请求选项显式对应。
use crate::{Error, Result};
use magumu_agent::model::Thinking;
use serde::{Deserialize, Serialize};

#[derive(
    Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
/// 模型目录声明的有限推理等级；序列化使用 snake_case，显式请求须通过能力准入。
pub enum ThinkingMetadata {
    /// 关闭推理，对应供应商 effort 值 `none`。
    Off,
    /// 使用最小推理投入，对应 `minimal`。
    Minimal,
    /// 使用低推理投入，对应 `low`。
    Low,
    /// 使用中等推理投入，对应 `medium`。
    Medium,
    /// 使用高推理投入，对应 `high`。
    High,
}
impl ThinkingMetadata {
    /// 返回协议参数使用的固定 effort 文本，关闭等级映射为 `none`。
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
    /// 转为内核显式推理请求；关闭映射为 `Off`，其他等级映射为 `Level`。
    pub fn into_core(self) -> Thinking {
        match self {
            Self::Off => Thinking::Off,
            Self::Minimal => Thinking::Level("minimal".into()),
            Self::Low => Thinking::Level("low".into()),
            Self::Medium => Thinking::Level("medium".into()),
            Self::High => Thinking::Level("high".into()),
        }
    }
}
