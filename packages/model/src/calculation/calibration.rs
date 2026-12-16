//! ModelService 代次拥有校准；关闭服务即释放，历史预算始终保持事实。
use crate::input_feedback::InputTokenFeedback;
use crate::transport::token_estimate::{Input, MAX_ANCHOR_ITEMS};
use std::collections::VecDeque;

#[derive(Default)]
/// 按协议输入域及图片模式隔离的 token 校准状态，最多保留八个域。
/// 由当前模型服务代次持有，以供应商实际输入用量学习缩放系数。
pub struct Calibration {
    domains: VecDeque<Domain>,
    input_limit: Option<usize>,
}
struct Domain {
    key: [u8; 32],
    images: bool,
    factor: f64,
    anchor: Input,
    actual: usize,
}
impl Calibration {
    /// 返回输入 token 估计；未学习的域使用基础值。
    /// 完整输入延续已知前缀时，以实际用量锚点加校准增量计算。
    pub fn estimate(&self, input: &Input) -> usize {
        let Some(domain) = self
            .domains
            .iter()
            .find(|d| d.images == input.images && d.key == input.domain)
        else {
            return input.base;
        };
        if input == &domain.anchor {
            return domain.actual;
        }
        if input.complete
            && input.domain == domain.key
            && input.items.starts_with(&domain.anchor.items)
        {
            let delta = input.base.saturating_sub(domain.anchor.base);
            return domain.actual.saturating_add(scale(delta, domain.factor));
        }
        scale(input.base, domain.factor)
    }
    /// 使用成功生成的正数输入用量更新校准，后续样本采用 0.2 权重。
    /// 终态后用量更正会清除对应域；失败、零用量及超过 4096 项的输入跳过学习。
    pub fn observe(&mut self, input: Input, sample: Sample) {
        if sample.corrected {
            self.domains
                .retain(|d| d.images != input.images || d.key != input.domain);
            return;
        }
        let Some(actual) = sample.input.filter(|n| *n > 0) else {
            return;
        };
        if !sample.success
            || input.base == 0
            || input.items.len() > MAX_ANCHOR_ITEMS
        {
            return;
        }
        let ratio = actual as f64 / input.base as f64;
        if !ratio.is_finite() || ratio <= 0.0 {
            return;
        }
        let previous = self
            .domains
            .iter()
            .position(|d| d.images == input.images && d.key == input.domain)
            .and_then(|index| self.domains.remove(index));
        let factor = previous.map_or(ratio, |d| 0.8 * d.factor + 0.2 * ratio);
        self.domains.push_back(Domain {
            key: input.domain,
            images: input.images,
            factor,
            anchor: input,
            actual,
        });
        if self.domains.len() > 8 {
            self.domains.pop_front();
        }
    }

    /// 使用明确拒绝的实际计数立即替换对应域的比例与锚点。
    /// 服务端上限仅保留在当前模型连接内存，并合并已知较小值。
    pub fn observe_rejection(
        &mut self,
        input: Input,
        feedback: InputTokenFeedback,
    ) {
        if feedback.limit == 0 || feedback.actual <= feedback.limit {
            return;
        }
        self.input_limit = Some(
            self.input_limit
                .map_or(feedback.limit, |limit| limit.min(feedback.limit)),
        );
        if input.base == 0 || input.items.len() > MAX_ANCHOR_ITEMS {
            return;
        }
        self.domains
            .retain(|d| d.images != input.images || d.key != input.domain);
        self.domains.push_back(Domain {
            key: input.domain,
            images: input.images,
            factor: feedback.actual as f64 / input.base as f64,
            anchor: input,
            actual: feedback.actual,
        });
        if self.domains.len() > 8 {
            self.domains.pop_front();
        }
    }

    /// 当前模型连接从服务端拒绝响应中学到的最小输入上限。
    pub fn input_limit(&self) -> Option<usize> {
        self.input_limit
    }
}
fn scale(base: usize, factor: f64) -> usize {
    let value = base as f64 * factor;
    // EMA 的二进制浮点误差在整数边界附近归并到最近整数。
    let nearest = value.round();
    if (value - nearest).abs() <= value.abs() * f64::EPSILON * 8.0 {
        return nearest as usize;
    }
    value.ceil() as usize
}
/// 流式绝对快照只在生成调用完成后提交一次；终态之后的更正冷启动。
#[derive(Default)]
pub struct Sample {
    input: Option<usize>,
    success: bool,
    terminal: bool,
    corrected: bool,
}
impl Sample {
    /// Record an absolute input-usage snapshot.
    pub fn usage(&mut self, input: u64) {
        let input = usize::try_from(input).ok();
        self.corrected |= self.terminal && self.input != input;
        self.input = input;
    }
    /// Record a terminal result; explicit finishes may correct prior status.
    pub fn finish(&mut self, success: bool) {
        self.terminal = true;
        self.success = success;
    }
    /// Record the legacy successful terminal marker once.
    pub fn finished(&mut self) {
        if !self.terminal {
            self.finish(true);
        }
    }
    /// Reject this sample after a failed generation call.
    pub fn failed(&mut self) {
        self.success = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::projection::StreamEvent;
    use crate::projection::{InputMessage, TokenInput};
    use proptest::prelude::*;
    fn input(text: String) -> Input {
        Input::portable(&TokenInput::Request {
            messages: vec![InputMessage::text("user", text)],
            tools: vec![],
        })
        .unwrap()
    }
    fn success(actual: usize) -> Sample {
        Sample {
            input: Some(actual),
            success: true,
            terminal: true,
            corrected: false,
        }
    }
    proptest! {
        #[test]
        fn rejection_replaces_stale_ratio_and_keeps_domains_isolated(
            size in 32usize..1024,
            limit in 32usize..10000,
            excess in 1usize..1000,
        ) {
            let frozen = input("a".repeat(size));
            let actual = limit + excess;
            let mut calibration = Calibration::default();
            calibration.observe(frozen.clone(), success(limit / 2));
            calibration.observe_rejection(frozen.clone(),
                InputTokenFeedback { actual, limit });
            prop_assert_eq!(calibration.estimate(&frozen), actual);
            prop_assert_eq!(calibration.input_limit(), Some(limit));
            let mut other = frozen.clone();
            other.domain = [9; 32];
            prop_assert_eq!(calibration.estimate(&other), other.base);
            let independent = Calibration::default();
            prop_assert_eq!(independent.estimate(&frozen), frozen.base);
            prop_assert_eq!(independent.input_limit(), None);
            calibration.observe_rejection(
                other,
                InputTokenFeedback {
                    actual: actual + limit,
                    limit: limit + 1,
                },
            );
            prop_assert_eq!(calibration.input_limit(), Some(limit));
            prop_assert_eq!(calibration.estimate(&frozen), actual);
            let mut failed = success(actual * 2);
            failed.failed();
            calibration.observe(frozen.clone(), failed);
            prop_assert_eq!(calibration.estimate(&frozen), actual);
        }

        #[test]
        fn anchor_delta_ema_and_late_correction(
            size in 4usize..512, actual in 1usize..10000,
        ) {
            let frozen = input("a".repeat(size));
            let mut calibration = Calibration::default();
            calibration.observe(frozen.clone(), success(actual));
            prop_assert_eq!(calibration.estimate(&frozen), actual);
            let mut next = frozen.clone();
            next.base += 12;
            next.items.push(([7; 32], 12 * 36));
            prop_assert_eq!(calibration.estimate(&next), actual
                + scale(12, actual as f64 / frozen.base as f64));
            calibration.observe(frozen.clone(), success(actual * 2));
            prop_assert_eq!(calibration.estimate(&next), actual * 2
                + scale(12, 1.2 * actual as f64 / frozen.base as f64));
            let mut changed = frozen.clone();
            changed.domain = [9; 32];
            prop_assert_eq!(calibration.estimate(&changed), changed.base);
            calibration.observe(changed.clone(), success(actual * 3));
            prop_assert_eq!(calibration.estimate(&changed), actual * 3);
            calibration.observe(frozen.clone(), Sample {
                corrected: true, ..success(actual + 1)
            });
            prop_assert_eq!(calibration.estimate(&frozen), frozen.base);
            prop_assert_eq!(calibration.estimate(&changed), actual * 3);
        }
        #[test]
        fn duplicate_usage_learns_once_and_failed_requests_skip(
            size in 4usize..512, actual in 1u64..10000,
        ) {
            let frozen = input("a".repeat(size));
            let mut sample = Sample::default();
            for _ in 0..3 {
                sample.event(&StreamEvent::UsageDetails(crate::ModelUsage {
                    input: actual,
                    output: 900,
                    cache_read: None,
                    cache_write: None,
                    reasoning: None,
                }));
            }
            sample.event(&StreamEvent::Finished);
            let mut calibration = Calibration::default();
            calibration.observe(frozen.clone(), sample);
            prop_assert_eq!(calibration.estimate(&frozen), actual as usize);
            let mut failed = success(actual as usize * 9);
            failed.failed();
            calibration.observe(frozen.clone(), failed);
            prop_assert_eq!(calibration.estimate(&frozen), actual as usize);
        }
    }
}
