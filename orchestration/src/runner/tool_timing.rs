//! 按需启用的单次已接受模型工具调用计时，仅记录无正文的阶段信息。
//!
//! prepare_admission 包含 budget_admission 和 authorization_prepare；
//! 父子阶段使用 inclusive 耗时，汇总时须避免将所有阶段直接相加。
use crate::{Error, Result, ToolSpec};
use sha2::{Digest, Sha256};
use std::{future::Future, time::Instant};
use tracing::{Instrument, Span};

pub(super) struct Timing(Option<CallTiming>);

struct CallTiming {
    agent: u64,
    run: u64,
    hash: String,
    span: Span,
    started: Instant,
    outcome: &'static str,
}

pub(in crate::runner) fn call_hash(agent: u64, run: u64, call: &str) -> String {
    let mut digest = Sha256::new();
    digest.update(b"magumu/tool-call-timing/v1\0");
    digest.update(agent.to_be_bytes());
    digest.update(run.to_be_bytes());
    digest.update((call.len() as u64).to_be_bytes());
    digest.update(call.as_bytes());
    format!("sha256:{:x}", digest.finalize())
}

impl Timing {
    pub(super) fn disabled() -> Self {
        Self(None)
    }
    pub(super) fn new(
        agent: u64,
        run: u64,
        call: &str,
        spec: Option<&ToolSpec>,
    ) -> Self {
        Self::with_enabled(enabled(), agent, run, call, spec)
    }

    fn with_enabled(
        enabled: bool,
        agent: u64,
        run: u64,
        call: &str,
        spec: Option<&ToolSpec>,
    ) -> Self {
        if !enabled {
            return Self(None);
        }
        let hash = call_hash(agent, run, call);
        let span = tracing::debug_span!(
            "tool_call_timing",
            agent,
            run,
            call_hash = %hash,
            tool = spec.map(|spec| spec.name.as_str()),
            generation = spec.map(|spec| spec.generation),
        );
        Self(Some(CallTiming {
            agent,
            run,
            hash,
            span,
            started: Instant::now(),
            outcome: "dropped",
        }))
    }

    pub(super) async fn measure<T>(
        &self,
        phase: &'static str,
        work: impl Future<Output = Result<T>>,
    ) -> Result<T> {
        let Some(call) = &self.0 else {
            return work.await;
        };
        let mut stage = Stage::new(call, phase);
        let result = work.instrument(call.span.clone()).await;
        stage.outcome = outcome(&result);
        result
    }

    pub(super) fn measure_sync<T>(
        &self,
        phase: &'static str,
        work: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        let Some(call) = &self.0 else {
            return work();
        };
        let mut stage = Stage::new(call, phase);
        let result = work();
        stage.outcome = outcome(&result);
        result
    }

    pub(super) fn finish(&mut self, outcome: &'static str) {
        if let Some(call) = &mut self.0 {
            call.outcome = outcome;
        }
    }
}

pub(in crate::runner) fn enabled() -> bool {
    tracing::enabled!(tracing::Level::DEBUG)
        && std::env::var_os("MAGUMU_PERF").as_deref()
            == Some(std::ffi::OsStr::new("1"))
}

pub(super) fn outcome<T>(result: &Result<T>) -> &'static str {
    match result {
        Ok(_) => "success",
        Err(Error::Cancelled) => "cancelled",
        Err(_) => "failed",
    }
}

struct Stage<'a> {
    call: &'a CallTiming,
    phase: &'static str,
    started: Instant,
    outcome: &'static str,
}

impl<'a> Stage<'a> {
    fn new(call: &'a CallTiming, phase: &'static str) -> Self {
        Self {
            call,
            phase,
            started: Instant::now(),
            outcome: "dropped",
        }
    }
}

impl Drop for Stage<'_> {
    fn drop(&mut self) {
        self.call.record(self.phase, self.started, self.outcome);
    }
}

impl CallTiming {
    fn record(&self, phase: &'static str, started: Instant, outcome: &str) {
        tracing::debug!(
            parent: &self.span,
            event = "tool_timing",
            agent = self.agent,
            run = self.run,
            call_hash = %self.hash,
            phase,
            outcome,
            offset_us = started.duration_since(self.started).as_micros() as u64,
            elapsed_us = started.elapsed().as_micros() as u64,
        );
    }
}

impl Drop for CallTiming {
    fn drop(&mut self) {
        self.record("call", self.started, self.outcome);
    }
}

#[cfg(test)]
#[path = "tool_timing_tests.rs"]
mod tests;
