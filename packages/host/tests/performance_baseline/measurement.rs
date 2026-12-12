//! Per-operation wall time and System allocator observations.

use super::{
    allocator,
    report::{Series, Unit},
};
use std::{future::Future, time::Instant};

pub(super) struct Observation {
    pub nanoseconds: u64,
    allocation_calls: u64,
    requested_bytes: u64,
    additional_peak_bytes: u64,
}

/// Construct arguments and the future before resetting the process meter.
pub(super) async fn measure<T>(
    operation: impl Future<Output = T>,
) -> (Observation, T) {
    allocator::reset_peak();
    let before = allocator::snapshot();
    let started = Instant::now();
    let result = operation.await;
    let nanoseconds = elapsed(started);
    let after = allocator::snapshot();
    (
        Observation {
            nanoseconds,
            allocation_calls: after[0] - before[0],
            requested_bytes: after[1] - before[1],
            additional_peak_bytes: after[3].saturating_sub(before[2]),
        },
        result,
    )
}

pub(super) fn elapsed(started: Instant) -> u64 {
    u64::try_from(started.elapsed().as_nanos()).expect("elapsed ns fits u64")
}

/// All collectors are allocated before the first measured operation.
pub(super) struct CallSamples {
    latency: Series,
    allocations: Series,
    requested: Series,
    peak: Series,
}

impl CallSamples {
    pub fn new(prefix: &str, operation: &str, samples: usize) -> Self {
        let series = |suffix: &str, unit| {
            Series::new(format!("{prefix}.{suffix}"), unit, operation, samples)
        };
        Self {
            latency: series("latency", Unit::Nanoseconds),
            allocations: series("allocation_calls", Unit::Count),
            requested: series("allocated_bytes", Unit::Bytes),
            peak: series("additional_peak_live_bytes", Unit::Bytes),
        }
    }

    pub fn record(&mut self, round: usize, observation: Observation) {
        self.latency.record(round, observation.nanoseconds);
        self.allocations.record(round, observation.allocation_calls);
        self.requested.record(round, observation.requested_bytes);
        self.peak.record(round, observation.additional_peak_bytes);
    }

    pub fn into_series(self) -> Vec<Series> {
        vec![self.latency, self.allocations, self.requested, self.peak]
    }
}
