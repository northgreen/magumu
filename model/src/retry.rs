//! 已编译的 Provider 重试策略；热路径只投影失败并执行有序匹配
use crate::{Error, Result, RetryFailure, RetryPolicy, RetryRule};
#[path = "retry_delay.rs"]
mod backoff;
pub use backoff::delay;

#[derive(Clone)]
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
pub struct Decision<'a> {
    pub policy: &'a RetryPolicy,
    pub rule_id: Option<&'a str>,
}
impl CompiledPolicy {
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
