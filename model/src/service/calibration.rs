//! Transport events adapt to the shared synchronous calibration state.
pub(super) use crate::calculation::{Calibration, Sample};

impl Sample {
    pub(crate) fn event(&mut self, event: &crate::projection::StreamEvent) {
        use crate::projection::StreamEvent;
        match event {
            StreamEvent::UsageDetails(usage) => self.usage(usage.input),
            StreamEvent::Finished => self.finished(),
            StreamEvent::End(finish) => self.finish(finish.error().is_none()),
            _ => {}
        }
    }
}
