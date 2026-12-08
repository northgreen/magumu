//! 显式超时转移图；身份默认选择与运行时故障转移保持独立。
use crate::{Error, ProviderSettings, Result};
use std::collections::BTreeSet;

/// 单次逻辑模型请求允许的总转移次数，包含不同分支。
pub const MAX_TRANSFERS: usize = 8;

/// 单个网络尝试的固定分类；正文、密钥、URL 和响应头均不进入失败链。
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AttemptFailure {
    /// 稳定错误分类。
    pub kind: String,
    /// 真实 HTTP 状态，超时和传输失败为空。
    pub status: Option<u16>,
    /// 阶段超时或传输失败的发生阶段。
    pub phase: Option<crate::ModelTimeoutPhase>,
    /// 只有阶段超时携带实际生效时限。
    pub timeout_ms: Option<u64>,
}

impl AttemptFailure {
    /// 阶段超时的完整证据；失败采样和转移裁决共用同一分类。
    pub(crate) fn allows_timeout_transfer(&self) -> bool {
        self.kind == "ModelTimeout"
            && self.phase.is_some()
            && self.timeout_ms.is_some()
    }

    pub(crate) fn from_error(error: &Error) -> Self {
        let failure = crate::RetryFailure::new(error, false);
        Self {
            kind: error.kind().into(),
            status: failure.http_status,
            phase: failure.phase,
            timeout_ms: match error {
                Error::ModelTimeout { timeout_ms, .. } => Some(*timeout_ms),
                _ => None,
            },
        }
    }
}

/// 仅全部实际尝试都是阶段超时、且尚未发布消费者事件时允许转移。
pub fn eligible(error: &Error) -> bool {
    matches!(error, Error::ProviderExhausted { failures, published: false }
        if !failures.is_empty()
            && failures.iter().all(AttemptFailure::allows_timeout_transfer))
}

/// 按配置顺序展开一个 Provider 的直接目标；Provider 目标展开其模型原顺序。
/// 未知引用、重复目标及空 Provider 均明确拒绝，绝不寻找隐式替代模型。
pub fn targets(
    providers: &[ProviderSettings],
    model: &str,
) -> Result<Vec<String>> {
    let (name, _) = crate::model_catalog::split_reference(model)?;
    let source = provider(providers, name)?;
    let mut targets = Vec::new();
    let mut seen = BTreeSet::new();
    for target in &source.retry.failover {
        for expanded in expand(providers, target)? {
            if !seen.insert(expanded.clone()) {
                return Err(Error::Configuration("故障转移目标重复".into()));
            }
            targets.push(expanded);
        }
    }
    Ok(targets)
}

fn provider<'a>(
    providers: &'a [ProviderSettings],
    name: &str,
) -> Result<&'a ProviderSettings> {
    providers
        .iter()
        .find(|value| value.name == name)
        .ok_or_else(|| {
            Error::Configuration(format!("故障转移 Provider 未知：{name}"))
        })
}

fn expand(providers: &[ProviderSettings], target: &str) -> Result<Vec<String>> {
    if target.contains('/') {
        let (name, model) = crate::model_catalog::split_reference(target)?;
        let provider = provider(providers, name)?;
        if !provider.models.iter().any(|value| value.name == model) {
            return Err(Error::Configuration(format!(
                "故障转移模型未知：{target}"
            )));
        }
        return Ok(vec![target.into()]);
    }
    let provider = provider(providers, target)?;
    if provider.models.is_empty() {
        return Err(Error::Configuration("故障转移 Provider 没有模型".into()));
    }
    Ok(provider
        .models
        .iter()
        .map(|model| provider.model_id(model))
        .collect())
}

/// 启动及动态候选共用的纯图校验；环和深度超限在任何网络访问前拒绝。
pub fn validate(providers: &[ProviderSettings]) -> Result<()> {
    let mut depths = std::collections::BTreeMap::new();
    for provider in providers {
        if provider.retry.failover.len() > MAX_TRANSFERS {
            return Err(Error::Configuration("故障转移目标最多八项".into()));
        }
        for model in &provider.models {
            visit(
                providers,
                &provider.model_id(model),
                &mut BTreeSet::new(),
                &mut depths,
            )?;
        }
    }
    Ok(())
}

fn visit(
    providers: &[ProviderSettings],
    model: &str,
    path: &mut BTreeSet<String>,
    depths: &mut std::collections::BTreeMap<String, usize>,
) -> Result<usize> {
    if let Some(depth) = depths.get(model) {
        return Ok(*depth);
    }
    if path.len() > MAX_TRANSFERS || !path.insert(model.into()) {
        return Err(Error::Configuration(
            "故障转移图存在循环或深度超过八次".into(),
        ));
    }
    let mut depth = 0;
    for target in targets(providers, model)? {
        depth = depth.max(visit(providers, &target, path, depths)? + 1);
    }
    if depth > MAX_TRANSFERS {
        return Err(Error::Configuration("故障转移图深度超过八次".into()));
    }
    path.remove(model);
    depths.insert(model.into(), depth);
    Ok(depth)
}
