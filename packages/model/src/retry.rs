//! 已编译的 Provider 重试策略；热路径只投影失败并执行有序匹配
use crate::{Error, Result, RetryFailure, RetryPolicy, RetryRule};
#[path = "retry_delay.rs"]
mod backoff;
pub use backoff::delay;

#[derive(Clone)]
/// 预编译消息正则与继承参数的 Provider 重试策略，按配置顺序首条命中。
pub struct CompiledPolicy {
    default: RetryPolicy,
    rules: Vec<CompiledRule>,
}
#[derive(Clone)]
struct CompiledRule {
    rule: RetryRule,
    message: Option<regex::Regex>,
    policy: RetryPolicy,
}
/// 一次失败匹配得到的有效重试参数，实际尝试次数由调用方检查。
pub struct Decision<'a> {
    /// 已合并规则覆盖的策略；尝试上限 `None` 表示无限，次数包含首次调用。
    pub policy: &'a RetryPolicy,
    /// 命中的规则 ID；采用默认策略时为 `None`。
    pub rule_id: Option<&'a str>,
}
impl CompiledPolicy {
    /// 校验各规则并编译消息正则，解析尝试上限与延迟继承关系。
    /// 规则的省略上限继承全局值，显式 null 解析为无限次；无效规则返回配置失败。
    pub fn new(policy: &RetryPolicy) -> Result<Self> {
        let rules = policy
            .rules
            .iter()
            .map(|rule| {
                rule.validate(policy)?;
                let message = rule
                    .message_regex
                    .as_deref()
                    .map(crate::settings::retry::compile)
                    .transpose()?;
                let mut selected = policy.clone();
                selected.rules.clear();
                selected.max_attempts =
                    rule.max_attempts.unwrap_or(policy.max_attempts);
                selected.initial_delay_ms =
                    rule.initial_delay_ms.unwrap_or(policy.initial_delay_ms);
                selected.max_delay_ms =
                    rule.max_delay_ms.unwrap_or(policy.max_delay_ms);
                Ok(CompiledRule {
                    rule: rule.clone(),
                    message,
                    policy: selected,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(Self {
            default: policy.clone(),
            rules,
        })
    }
    /// 为尚未发布事件的 HTTP 或传输失败选择首条匹配规则，随后回退到默认策略。
    /// 已发布事件、认证拒绝及其他非候选失败返回 `None`；返回值仅表示策略匹配。
    pub fn select(
        &self,
        error: &Error,
        published: bool,
    ) -> Option<Decision<'_>> {
        let failure = RetryFailure::new(error, published);
        if !failure.eligible() {
            return None;
        }
        for rule in &self.rules {
            if rule.matches(&failure) {
                return Some(Decision {
                    policy: &rule.policy,
                    rule_id: Some(&rule.rule.id),
                });
            }
        }
        let allowed = failure
            .http_status
            .map_or(self.default.transport_errors, |status| {
                self.default.statuses.contains(&status)
            });
        allowed.then_some(Decision {
            policy: &self.default,
            rule_id: None,
        })
    }
}
impl CompiledRule {
    fn matches(&self, failure: &RetryFailure<'_>) -> bool {
        self.rule.http_status.as_ref().is_none_or(|values| {
            failure
                .http_status
                .is_some_and(|status| values.contains(&status))
        }) && self.rule.code.as_ref().is_none_or(|values| {
            failure
                .code
                .is_some_and(|code| values.iter().any(|v| v == code))
        }) && self.message.as_ref().is_none_or(|pattern| {
            failure
                .message
                .is_some_and(|message| pattern.is_match(message))
        })
    }
}
