//! 显式超时转移图；身份默认选择与运行时故障转移保持独立。
use crate::{Error, ProviderConfig, Result};
use std::collections::BTreeSet;

/// 单次逻辑模型请求允许的总转移次数，包含不同分支。
pub const MAX_TRANSFERS: usize = 8;

/// 目标使用完整可移植正文及工具协议骨架，供应商 opaque 状态留在原 Journal。
pub(crate) fn discard_foreign_replay(
    messages: &mut [crate::Message],
    domain: &str,
) {
    for message in messages {
        if message
            .replay
            .as_ref()
            .is_some_and(|state| state.domain != domain)
        {
            message.replay = None;
        }
    }
}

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
        if !failures.is_empty() && failures.iter().all(|failure|
            failure.kind == "ModelTimeout"
                && failure.phase.is_some()
                && failure.timeout_ms.is_some()))
}

/// 按配置顺序展开一个 Provider 的直接目标；Provider 目标展开其模型原顺序。
/// 未知引用、重复目标及空 Provider 均明确拒绝，绝不寻找隐式替代模型。
pub fn targets(
    providers: &[ProviderConfig],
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
    providers: &'a [ProviderConfig],
    name: &str,
) -> Result<&'a ProviderConfig> {
    providers
        .iter()
        .find(|value| value.name == name)
        .ok_or_else(|| {
            Error::Configuration(format!("故障转移 Provider 未知：{name}"))
        })
}

fn expand(providers: &[ProviderConfig], target: &str) -> Result<Vec<String>> {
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
pub fn validate(providers: &[ProviderConfig]) -> Result<()> {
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
    providers: &[ProviderConfig],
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ModelTimeoutPhase;

    #[test]
    fn transferring_projects_portable_history_without_mutating_source_or_tool_links()
     {
        let mut message = crate::Message::text("assistant", "retained body");
        message.calls.push(crate::ToolCall {
            id: "call-1".into(),
            name: "test.count".into(),
            arguments: serde_json::json!({}),
        });
        message.replay = Some(crate::ModelReplay {
            domain: "original-domain".into(),
            items: vec![],
            summary: vec![],
        });
        let mut projected = vec![message.clone()];
        discard_foreign_replay(&mut projected, "target-domain");
        assert!(projected[0].replay.is_none());
        assert!(message.replay.is_some());
        assert_eq!(projected[0].content, message.content);
        assert_eq!(projected[0].calls[0].id, "call-1");
        assert_eq!(projected[0].calls[0].name, "test.count");
        let mut own_domain = vec![message.clone()];
        discard_foreign_replay(&mut own_domain, "original-domain");
        assert_eq!(own_domain[0].replay, message.replay);
    }

    #[test]
    fn every_actual_attempt_must_be_a_stage_timeout_and_unpublished() {
        let failures: Vec<_> = [
            ModelTimeoutPhase::Connect,
            ModelTimeoutPhase::ResponseHeaders,
            ModelTimeoutPhase::ResponseBody,
        ]
        .into_iter()
        .map(|phase| {
            AttemptFailure::from_error(&Error::ModelTimeout {
                phase,
                timeout_ms: 30,
            })
        })
        .collect();
        assert!(eligible(&Error::ProviderExhausted {
            failures: failures.clone(),
            published: false,
        }));
        assert!(!eligible(&Error::ProviderExhausted {
            failures: failures.clone(),
            published: true,
        }));
        for error in [
            Error::Cancelled,
            Error::PermissionDenied("denied".into()),
            Error::Knowledge(magumu_knowledge::Error::Budget),
            Error::ModelHttp {
                status: 401,
                code: None,
                message: "denied".into(),
                retry_after_ms: None,
            },
            Error::ModelHttp {
                status: 403,
                code: None,
                message: "denied".into(),
                retry_after_ms: None,
            },
            Error::ModelTransport {
                phase: ModelTimeoutPhase::Connect,
            },
        ] {
            assert!(!eligible(&error));
            let mut mixed = failures.clone();
            mixed.push(AttemptFailure::from_error(&error));
            assert!(!eligible(&Error::ProviderExhausted {
                failures: mixed,
                published: false,
            }));
        }
        assert!(!eligible(&Error::ProviderExhausted {
            failures: vec![],
            published: false,
        }));
    }
}
