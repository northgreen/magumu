//! UI-only round execution; backend busy duration is a measurement window.

use super::{
    BusyWindow, Duration, Instant, PREFIX, Ready, Result, Samples, Unit,
    WARMUP, failure, finish, json, mpsc, nanoseconds, observe_deadlines,
    require, workload,
};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use magumu_tui::components::{DesktopSession, InputAction};
use ratatui::{Terminal, backend::TestBackend};

pub(super) async fn rounds(
    desktop: &DesktopSession,
    samples: usize,
    ready: mpsc::UnboundedSender<Ready>,
    observations: &mut Samples,
) -> Result<()> {
    let mut terminal =
        Terminal::new(TestBackend::new(workload::WIDTH, workload::HEIGHT))
            .map_err(failure)?;
    for character in PREFIX.chars() {
        key(desktop, KeyCode::Char(character)).await?;
    }
    prepare(desktop).await?;
    draw(desktop, &mut terminal)?;
    for round in 0..samples + WARMUP {
        let (trigger, triggered) = tokio::sync::oneshot::channel();
        ready
            .send(trigger)
            .map_err(|_| failure("backend observer closed"))?;
        let window = triggered.await.map_err(failure)?;
        observe_round(desktop, &mut terminal, round, window, observations)
            .await?;
        key(desktop, KeyCode::Backspace).await?;
        prepare(desktop).await?;
        draw(desktop, &mut terminal)?;
    }
    Ok(())
}

async fn observe_round(
    desktop: &DesktopSession,
    terminal: &mut Terminal<TestBackend>,
    round: usize,
    window: BusyWindow,
    observations: &mut Samples,
) -> Result<()> {
    let started = window.started;
    let mut phases = json!({"trigger_ns": 0});
    let (mut ticks, mut frame) = (None, None);
    let waited = tokio::time::timeout(Duration::from_secs(30), async {
        tokio::join!(
            async {
                ticks = Some(observe_deadlines(window).await);
            },
            async {
                frame = Some(
                    key_frame(desktop, terminal, started, &mut phases).await,
                );
            },
        );
    })
    .await
    .map_err(|_| failure("UI busy round exceeded 30 seconds"));
    let tick_result = match ticks {
        Some(Ok(trace)) => {
            record_ticks(round, &trace, observations);
            let covered =
                super::ticks::summarize(&trace.intervals, trace.ended_ns)
                    .plan_covers_busy;
            if let Some(Ok(completed)) = frame.as_ref() {
                let during = *completed <= trace.ended_ns;
                observations.record(round, "key_completed_during_busy", Unit::Count,
                    "0/1; raw mean is ratio of final visible frames completed during busy",
                    u64::from(during));
                phases["completed_during_busy"] = json!(during);
                phases["busy_end_ns"] = json!(trace.ended_ns);
            }
            require(covered, "UI tick plan missed actual busy interval")
        }
        Some(Err(error)) => Err(error),
        None => Ok(()),
    };
    let frame_result = match frame {
        Some(Ok(completed)) => {
            observations.record(
                round,
                "key_to_visible",
                Unit::Nanoseconds,
                "backend trigger to final managed Key+Prepare+draw completion",
                completed,
            );
            observations.record(round, "key_draw_completed", Unit::Count,
                "exact 1; final current draft visible regardless of completion latency", 1);
            Ok(())
        }
        Some(Err(error)) => {
            phases["error"] = json!(error.to_string());
            observations.record(round, "key_draw_completed", Unit::Count,
                "exact 1; final current draft visible regardless of completion latency", 0);
            Err(error)
        }
        None => {
            phases["error"] = json!("UI busy round exceeded 30 seconds");
            observations.record(round, "key_draw_completed", Unit::Count,
                "exact 1; final current draft visible regardless of completion latency", 0);
            Ok(())
        }
    };
    observations
        .evidence
        .push(json!({"round": round, "frame": phases}));
    // Preserve the original typed dispatch error before secondary timeout details.
    finish(finish(frame_result, tick_result), waited)
}

fn record_ticks(
    round: usize,
    trace: &super::ticks::Trace,
    observations: &mut Samples,
) {
    let summary = super::ticks::summarize(&trace.intervals, trace.ended_ns);
    for (id, unit, operation, value) in [
        (
            "max_tick_gap",
            Unit::Nanoseconds,
            "maximum actual UI tick gap including postbusy",
            summary.max_gap_ns,
        ),
        (
            "max_deadline_lateness",
            Unit::Nanoseconds,
            "maximum lateness beyond fixed UI 2ms deadlines including postbusy",
            summary.max_lateness_ns,
        ),
        (
            "ticks_completed_during_busy",
            Unit::Count,
            "ticks completed within actual busy interval",
            summary.completed_during_busy,
        ),
        (
            "ticks_completed_after_busy",
            Unit::Count,
            "ticks completed after actual busy end",
            summary.completed_after_busy,
        ),
        (
            "ticks_observed_during_busy",
            Unit::Count,
            "0/1; raw mean is ratio of rounds with actual busy-time ticks",
            u64::from(summary.busy_observed()),
        ),
    ] {
        observations.record(round, id, unit, operation, value);
    }
    observations.evidence.push(trace.evidence(round));
}

async fn key_frame(
    desktop: &DesktopSession,
    terminal: &mut Terminal<TestBackend>,
    started: Instant,
    phases: &mut serde_json::Value,
) -> Result<u64> {
    phases["key_started_ns"] = json!(nanoseconds(started.elapsed()));
    key(desktop, KeyCode::Char('x')).await?;
    phases["key_completed_ns"] = json!(nanoseconds(started.elapsed()));
    phases["prepare_started_ns"] = json!(nanoseconds(started.elapsed()));
    prepare(desktop).await?;
    phases["prepare_completed_ns"] = json!(nanoseconds(started.elapsed()));
    phases["draw_started_ns"] = json!(nanoseconds(started.elapsed()));
    draw(desktop, terminal)?;
    phases["draw_completed_ns"] = json!(nanoseconds(started.elapsed()));
    let cells = terminal
        .backend()
        .buffer()
        .content
        .iter()
        .map(|cell| cell.symbol())
        .collect::<String>();
    require(
        cells.contains(&format!("{PREFIX}x")),
        "busy UI frame did not display the current draft character",
    )?;
    let completed = nanoseconds(started.elapsed());
    phases["visible_ns"] = json!(completed);
    Ok(completed)
}

async fn key(desktop: &DesktopSession, code: KeyCode) -> Result<()> {
    let reply = desktop
        .dispatch(InputAction::Key(KeyEvent::new(code, KeyModifiers::NONE)))
        .await
        .map_err(failure)?;
    require(
        reply.command.is_none()
            && reply.auto_assign.is_none()
            && !reply.quitting,
        "busy key unexpectedly submitted work or quit",
    )
}

async fn prepare(desktop: &DesktopSession) -> Result<()> {
    let reply = desktop
        .dispatch(InputAction::Prepare {
            width: workload::WIDTH,
            height: workload::HEIGHT,
        })
        .await
        .map_err(failure)?;
    require(
        reply.command.is_none()
            && reply.auto_assign.is_none()
            && !reply.quitting,
        "busy preparation unexpectedly submitted work or quit",
    )
}

fn draw(
    desktop: &DesktopSession,
    terminal: &mut Terminal<TestBackend>,
) -> Result<()> {
    terminal
        .draw(|frame| desktop.draw(frame))
        .map_err(failure)?;
    Ok(())
}
