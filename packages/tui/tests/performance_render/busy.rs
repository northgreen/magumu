//! Observe UI latency while the actual backend LocalSet computes synchronously.

use super::{
    Result, failure, finish,
    progress::{Progress, Samples},
    report::{Collection, Unit, WARMUP},
    require, workload,
};
use composition_host::Application;
use futures_util::FutureExt;
use magumu_session_api::Snapshot;
use magumu_tui::{Bindings, components::DesktopSession};
use serde_json::json;
use std::{
    panic::AssertUnwindSafe,
    time::{Duration, Instant},
};
use tokio::sync::{mpsc, oneshot};

const PERIOD: Duration = Duration::from_millis(2);
const TICKS: u32 = 25;
const BUSY: Duration = Duration::from_millis(50);
const PREFIX: &str = "BUSY_UI_";
type Ready = oneshot::Sender<BusyWindow>;

struct BusyWindow {
    started: Instant,
    ended: oneshot::Receiver<Instant>,
}

#[path = "ticks.rs"]
mod ticks;
#[path = "busy_ui.rs"]
mod ui;

impl ticks::Trace {
    fn evidence(&self, sample: usize) -> serde_json::Value {
        let summary = ticks::summarize(&self.intervals, self.ended_ns);
        json!({
            "sample": sample, "busy_start_ns": 0,
            "busy_end_ns": self.ended_ns,
            "plan_covers_busy": summary.plan_covers_busy,
            "intersecting_ticks": summary.intersecting_ticks,
            "busy_observed": summary.busy_observed(),
            "ticks": self.intervals.iter().map(|tick| json!({
                "planned_start_ns": tick.planned_start_ns,
                "deadline_ns": tick.deadline_ns,
                "polled_ns": tick.polled_ns,
                "completed_ns": tick.completed_ns,
                "intersects_busy": tick.intersects_busy(self.ended_ns),
                "completed_during_busy": tick.completes_during_busy(self.ended_ns),
            })).collect::<Vec<_>>(),
        })
    }
}

/// Each next-round readiness acknowledges completion and reset of the last one.
pub(super) async fn sample(
    app: &Application,
    snapshot: Snapshot,
    samples: usize,
    progress: Progress,
) -> Result<()> {
    eprintln!(
        "render baseline: synchronous backend busy, 2ms UI deadlines, {samples} samples"
    );
    let domain = app.ui_domain().await?;
    require(
        domain.belongs_to(app),
        "busy UI domain belongs to another app",
    )?;
    let mut identity = Collection::default();
    identity.workload.insert("synchronous_busy_isolation".into(), json!({
        "scenario_revision": "busy-observation-v3",
        "busy_thread": "actual actor/backend current-thread LocalSet; no await during busy interval",
        "busy_duration_ns": BUSY.as_nanos() as u64,
        "ui_tick_period_ns": PERIOD.as_nanos() as u64,
        "ui_deadlines_per_sample": "at least 25; extend schedule through actual busy end",
        "ui_loop": "join! 2ms deadline observer with managed Key + Prepare + Terminal.draw",
        "mount": "UI domain; mount, prefix, Prepare and first draw finish before readiness",
        "response_anchor": "backend trigger to final visible draft; slow completion is measured",
        "busy_completion": "0/1 per sample; mean of raw values is the busy completion ratio",
        "key_draw_completed": "exact 1; final current draft must be visible regardless of latency",
        "input": "append x to BUSY_UI_ then Backspace reset outside sampling",
        "max_tick_gap": "all actual successive tick gaps, including postbusy completions",
        "max_deadline_lateness": "all fixed 2ms deadlines, including postbusy completions",
        "core_and_ui": "dedicated domains in original single Application",
        "tick_overlap": "polled before busy end and completed after busy start",
        "busy_observed": "0/1; at least one tick completed during actual busy interval",
        "observation_timeout_seconds": 30,
    }));
    progress.publish(identity);
    let (ready, mut readiness) = mpsc::unbounded_channel();
    let recording = progress.clone();
    let task = tokio::task::spawn_local(async move {
        domain
            .run(move |local| {
                Box::pin(run_ui(local, snapshot, samples, ready, recording))
            })
            .await
    });
    let mut backend_samples = Samples::default();
    let measured = backend(&mut readiness, samples, &mut backend_samples).await;
    progress.publish(backend_samples.collection("ui_backend_busy_windows"));
    drop(readiness);
    let ui = task
        .await
        .map_err(|error| failure(error.to_string()))
        .and_then(|result| result);
    // A UI business error precedes a secondary closed readiness channel.
    finish(ui, measured)
}

async fn backend(
    readiness: &mut mpsc::UnboundedReceiver<Ready>,
    samples: usize,
    observations: &mut Samples,
) -> Result<()> {
    for round in 0..samples + WARMUP {
        let ready =
            tokio::time::timeout(Duration::from_secs(30), readiness.recv())
                .await
                .map_err(|_| failure("UI busy probe readiness timeout"))?
                .ok_or_else(|| {
                    failure("UI busy probe ended before readiness")
                })?;
        let started = Instant::now();
        let (finished, ended) = oneshot::channel();
        ready
            .send(BusyWindow { started, ended })
            .map_err(|_| failure("UI trigger receiver closed"))?;
        let until = started + BUSY;
        let mut value = round as u64 + 1;
        while Instant::now() < until {
            value = value.wrapping_mul(6364136223846793005).wrapping_add(1);
            std::hint::black_box(value);
        }
        let ended = Instant::now();
        let duration = nanoseconds(ended.duration_since(started));
        observations.record(
            round,
            "actual_duration",
            Unit::Nanoseconds,
            "synchronous backend-thread CPU interval; no await",
            duration,
        );
        observations.evidence.push(json!({"round": round,
            "busy_start_ns": 0, "busy_end_ns": duration}));
        finished
            .send(ended)
            .map_err(|_| failure("UI busy-end observer closed"))?;
        // Awaiting the next readiness yields the backend to any queued providers.
    }
    Ok(())
}

async fn run_ui(
    app: Application,
    snapshot: Snapshot,
    samples: usize,
    ready: mpsc::UnboundedSender<Ready>,
    progress: Progress,
) -> Result<()> {
    let desktop = DesktopSession::mount_in_application(
        app.clone(),
        Bindings::default(),
        snapshot,
    )
    .await
    .map_err(failure)?;
    let mut observations = Samples::default();
    let result = AssertUnwindSafe(async {
        require(
            desktop.owner_context().belongs_to(&app.runtime()),
            "busy desktop belongs to another runtime",
        )?;
        ui::rounds(&desktop, samples, ready, &mut observations).await
    })
    .catch_unwind()
    .await
    .unwrap_or_else(|payload| {
        let message = payload
            .downcast_ref::<String>()
            .map(String::as_str)
            .or_else(|| payload.downcast_ref::<&str>().copied())
            .unwrap_or("unknown panic payload");
        Err(failure(format!("busy UI panicked: {message}")))
    });
    progress.publish(observations.collection("ui_backend_busy_ticks"));
    let closed = desktop.close().await.map_err(failure);
    let mut correctness = Collection::default();
    if result.is_ok() {
        correctness.verified("ui_key_and_draw_eventually_completed");
        correctness.verified("ui_busy_scope_identity_checked");
        correctness.verified("ui_tick_schedule_covers_actual_busy_interval");
    }
    if closed.is_ok() {
        correctness.verified("ui_busy_desktop_closed");
    }
    progress.publish(correctness);
    finish(result, closed)
}

async fn observe_deadlines(mut window: BusyWindow) -> Result<ticks::Trace> {
    let started = window.started;
    let mut trace = ticks::Trace::default();
    let mut ended = None;
    for tick in 1.. {
        let deadline = started + PERIOD * tick;
        let polled = Instant::now();
        tokio::time::sleep_until(tokio::time::Instant::from_std(deadline))
            .await;
        let now = Instant::now();
        trace.intervals.push(ticks::Tick {
            planned_start_ns: nanoseconds(PERIOD * (tick - 1)),
            deadline_ns: nanoseconds(PERIOD * tick),
            polled_ns: nanoseconds(polled.duration_since(started)),
            completed_ns: nanoseconds(now.duration_since(started)),
        });
        if ended.is_none() {
            match window.ended.try_recv() {
                Ok(value) => ended = Some(value),
                Err(oneshot::error::TryRecvError::Empty) => {}
                Err(error) => return Err(failure(error)),
            }
        }
        if tick >= TICKS && ended.is_some_and(|ended| deadline >= ended) {
            trace.ended_ns =
                nanoseconds(ended.expect("busy ended").duration_since(started));
            return Ok(trace);
        }
    }
    unreachable!("tick schedule ends after the actual busy interval")
}

fn nanoseconds(duration: Duration) -> u64 {
    u64::try_from(duration.as_nanos())
        .expect("UI interval fits u64 nanoseconds")
}
