//! 私有检查点观测；所有阶段均为inclusive，嵌套耗时不可相加。
//! append_wall包含编码、组件调用和IO的完整等待。
use crate::{Error, runner::WorkerEvent};
use std::{sync::OnceLock, time::Instant};

static ORIGIN: OnceLock<Instant> = OnceLock::new();

pub(crate) fn enabled() -> bool {
    tracing::enabled!(tracing::Level::DEBUG)
        && perf_enabled(std::env::var_os("MAGUMU_PERF").as_deref())
}

fn perf_enabled(value: Option<&std::ffi::OsStr>) -> bool {
    value == Some(std::ffi::OsStr::new("1"))
}

pub(crate) struct Timing {
    sequence: u64,
    started: Instant,
    phase: &'static str,
    outcome: &'static str,
    error_kind: Option<&'static str>,
}

impl Timing {
    pub(crate) fn new(sequence: u64, phase: &'static str) -> Option<Self> {
        Self::with_enabled(enabled(), sequence, phase)
    }

    fn with_enabled(
        enabled: bool,
        sequence: u64,
        phase: &'static str,
    ) -> Option<Self> {
        if !enabled {
            return None;
        }
        ORIGIN.get_or_init(Instant::now);
        Some(Self {
            sequence,
            started: Instant::now(),
            phase,
            outcome: "dropped",
            error_kind: None,
        })
    }

    pub(super) fn fork(&self, phase: &'static str) -> Self {
        Self { phase, ..*self }
    }

    pub(super) fn record(
        &self,
        phase: &'static str,
        outcome: &'static str,
        error: Option<&Error>,
        queue_len: usize,
    ) {
        tracing::debug!(
            event = "checkpoint_timing",
            sequence = self.sequence,
            phase,
            outcome,
            error_kind = error.map(Error::kind),
            queue_len,
            monotonic_us = ORIGIN.get().unwrap().elapsed().as_micros() as u64,
            elapsed_us = self.started.elapsed().as_micros() as u64,
        );
    }

    pub(crate) fn finish(
        mut self,
        outcome: &'static str,
        error: Option<&Error>,
    ) {
        self.outcome = outcome;
        self.error_kind = error.map(Error::kind);
    }
}

impl Drop for Timing {
    fn drop(&mut self) {
        tracing::debug!(
            event = "checkpoint_timing",
            sequence = self.sequence,
            phase = self.phase,
            outcome = self.outcome,
            error_kind = self.error_kind,
            monotonic_us = ORIGIN.get().unwrap().elapsed().as_micros() as u64,
            elapsed_us = self.started.elapsed().as_micros() as u64,
        );
    }
}

pub(crate) fn gate(event: &WorkerEvent, pending: usize, last: Option<u64>) {
    if !enabled() {
        return;
    }
    let (operation, run) = match event {
        WorkerEvent::AdmitTool { run, .. } => ("admit_tool", Some(*run)),
        WorkerEvent::Authorize { run, .. } => ("authorize", Some(*run)),
        WorkerEvent::Prepare { run, .. } => ("prepare", Some(*run)),
        WorkerEvent::ExternalPrepare { run, .. } => {
            ("external_prepare", Some(*run))
        }
        WorkerEvent::ResourceQuestion { run, .. } => {
            ("resource_question", Some(*run))
        }
        WorkerEvent::Summary { run, .. } => ("summary", Some(*run)),
        WorkerEvent::Compartments { .. } => ("compartments", None),
        WorkerEvent::Knowledge { .. } => ("knowledge", None),
        _ => return,
    };
    tracing::debug!(
        event = "checkpoint_gate",
        phase = "deferred",
        operation,
        run,
        pending_checkpoint_count = pending,
        last_sequence = last,
        monotonic_us =
            ORIGIN.get_or_init(Instant::now).elapsed().as_micros() as u64,
    );
}

#[cfg(test)]
mod tests;
