//! 身份解析阶段的唯一选择器；HTTP错误绝不进入此模块。
mod engine;
pub mod failover;
use crate::{Error, Result};
use serde::{Deserialize, Serialize};
/// 无已发布模型时的统一引导，应用与终端复用同一说明。
pub const CONFIGURATION_GUIDE: &str = concat!(
    "尚无可用模型：请配置Provider或装配模型；",
    "config models import-pi可导入元数据目录",
);

/// 可查询的实际身份和回退原因；历史请求继续保存原始模型身份。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelSelection {
    /// 用户指定或恢复的身份。
    pub requested: Option<String>,
    /// 实际已发布模型身份。
    pub resolved: String,
    /// requested、default 或 first_available。
    pub reason: String,
}
/// 按显式发布顺序选择；空 requested 表示未指定。
pub fn select(
    requested: Option<&str>,
    default: Option<&str>,
    available: &[String],
) -> Result<ModelSelection> {
    let requested = requested.filter(|name| !name.is_empty());
    if let Some(name) = requested {
        if !crate::model_catalog::valid_model_name(name) {
            return Err(Error::Configuration("请求模型身份无效".into()));
        }
        if name.contains('/') {
            crate::model_catalog::split_reference(name)?;
        }
    }
    let selected = requested
        .filter(|name| available.iter().any(|v| v == name))
        .map(|name| (name, "requested"))
        .or_else(|| {
            default
                .filter(|name| available.iter().any(|v| v == name))
                .map(|name| (name, "default"))
        })
        .or_else(|| {
            available
                .first()
                .map(|name| (name.as_str(), "first_available"))
        })
        .ok_or(Error::NoAvailableModel)?;
    Ok(ModelSelection {
        requested: requested.map(str::to_owned),
        resolved: selected.0.into(),
        reason: selected.1.into(),
    })
}
