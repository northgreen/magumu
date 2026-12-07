//! Legacy usage events adapt to model-owned calibration state.
use crate::ModelEvent;
use crate::model::token_estimate::Input;

#[derive(Default)]
pub(super) struct Calibration(magumu_model::calculation::Calibration);
impl Calibration {
    pub(super) fn estimate(&self, input: &Input) -> usize {
        self.0.estimate(&input.snapshot)
    }
    pub(super) fn observe(&mut self, input: Input, sample: Sample) {
        self.0.observe(input.snapshot, sample.0);
    }
}
#[derive(Default)]
pub(super) struct Sample(magumu_model::calculation::Sample);
impl Sample {
    pub(super) fn event(&mut self, event: &ModelEvent) {
        match event {
            ModelEvent::Usage { input, .. } => self.0.usage(*input),
            ModelEvent::UsageDetails(usage) => self.0.usage(usage.input),
            ModelEvent::Finished => self.0.finished(),
            ModelEvent::End(finish) => {
                self.0.finish(finish.error().is_none());
            }
            _ => {}
        }
    }
    pub(super) fn failed(&mut self) {
        self.0.failed();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Message, TokenInput};
    use proptest::prelude::*;
    proptest! {
        #[test]
        fn duplicate_usage_learns_once_and_failed_requests_skip(
            size in 4usize..512, actual in 1u64..10000,
        ) {
            let frozen = Input::portable(&TokenInput::Request {
                messages: vec![Message::text("user", "a".repeat(size))],
                tools: vec![],
            }).unwrap();
            let mut sample = Sample::default();
            for _ in 0..3 {
                sample.event(&ModelEvent::Usage { input: actual, output: 900 });
            }
            sample.event(&ModelEvent::Finished);
            let mut calibration = Calibration::default();
            calibration.observe(frozen.clone(), sample);
            prop_assert_eq!(calibration.estimate(&frozen), actual as usize);
            let mut failed = Sample::default();
            failed.event(&ModelEvent::Usage {
                input: actual * 9, output: 900,
            });
            failed.event(&ModelEvent::Finished);
            failed.failed();
            calibration.observe(frozen.clone(), failed);
            prop_assert_eq!(calibration.estimate(&frozen), actual as usize);
        }
    }
}
