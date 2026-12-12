//! Managed input, Prepare and TestBackend frames on the real UI domain.

use super::{Result, caught, failure, finish, report, require};
use composition_host::Application;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use futures_util::FutureExt;
use magumu_session_api::Snapshot;
use magumu_tui::{
    Bindings,
    components::{DesktopSession, InputAction, InputReply},
};
use ratatui::{Terminal, backend::TestBackend};
use report::{Series, WARMUP, timed, timed_async};
use std::panic::AssertUnwindSafe;

pub(super) const WIDTH: u16 = 120;
pub(super) const HEIGHT: u16 = 35;
pub(super) const PREFIX: &str = "BASELINE_";

/// Transfer owned facts to the application-owned UI thread and await its work.
pub(super) async fn sample_in_domain(
    application: &Application,
    snapshot: Snapshot,
    samples: usize,
) -> Result<Vec<Series>> {
    let domain = application.ui_domain().await?;
    require(
        domain.thread_id() != std::thread::current().id(),
        "UI domain shares the actor backend thread",
    )?;
    domain
        .run(move |application| {
            Box::pin(sample(application, snapshot, samples))
        })
        .await
}

/// Close the mounted desktop on success, error and caught panic paths.
async fn sample(
    application: Application,
    snapshot: Snapshot,
    samples: usize,
) -> Result<Vec<Series>> {
    let desktop = DesktopSession::mount_in_application(
        application,
        Bindings::default(),
        snapshot,
    )
    .await
    .map_err(failure)?;
    let result = AssertUnwindSafe(exercise(&desktop, samples))
        .catch_unwind()
        .await;
    let cleanup = desktop.close().await.map_err(failure);
    finish(caught(result), cleanup)
}

/// Prepare the terminal and prefix before warming four full input/frame cycles.
async fn exercise(
    desktop: &DesktopSession,
    samples: usize,
) -> Result<Vec<Series>> {
    let mut terminal =
        Terminal::new(TestBackend::new(WIDTH, HEIGHT)).map_err(failure)?;
    prepare(desktop).await?;
    for character in PREFIX.chars() {
        check_reply(
            desktop
                .dispatch(key(KeyCode::Char(character)))
                .await
                .map_err(failure)?,
        )?;
    }
    prepare(desktop).await?;
    draw_checked(desktop, &mut terminal, false)?;
    let mut series = ui_series(samples);
    for round in 0..samples + WARMUP {
        sample_frame(desktop, &mut terminal, round, &mut series).await?;
        reset(desktop, &mut terminal).await?;
    }
    let quit = InputAction::Key(KeyEvent::new(
        KeyCode::Char('d'),
        KeyModifiers::CONTROL,
    ));
    require(
        desktop.dispatch(quit).await.map_err(failure)?.quitting,
        "managed Ctrl+D did not request quit",
    )?;
    Ok(series)
}

/// Allocate each collector ahead of the first measured managed dispatch.
fn ui_series(samples: usize) -> Vec<Series> {
    [
        (
            "managed_input",
            "DesktopSession Key dispatch of one character",
        ),
        (
            "managed_prepare",
            "DesktopSession Prepare dispatch at 120 x 35",
        ),
        (
            "managed_draw",
            "Terminal.draw: UI render, diff and TestBackend draw",
        ),
    ]
    .into_iter()
    .map(|(id, operation)| Series::new(id, "Us", operation, samples))
    .collect()
}

/// Exclude event construction, reply validation and cell inspection from time.
async fn sample_frame(
    desktop: &DesktopSession,
    terminal: &mut Terminal<TestBackend>,
    round: usize,
    series: &mut [Series],
) -> Result<()> {
    let input = key(KeyCode::Char('x'));
    let (ns, reply) = timed_async(desktop.dispatch(input)).await;
    check_reply(reply.map_err(failure)?)?;
    series[0].record(round, ns);
    let input = InputAction::Prepare {
        width: WIDTH,
        height: HEIGHT,
    };
    let (ns, reply) = timed_async(desktop.dispatch(input)).await;
    check_reply(reply.map_err(failure)?)?;
    series[1].record(round, ns);
    let (ns, frame) =
        timed(|| terminal.draw(|frame| desktop.draw(frame)).map(|_| ()));
    frame.map_err(failure)?;
    check_frame(terminal, true)?;
    series[2].record(round, ns);
    Ok(())
}

/// Restore the same editor and terminal difference baseline for every sample.
async fn reset(
    desktop: &DesktopSession,
    terminal: &mut Terminal<TestBackend>,
) -> Result<()> {
    check_reply(
        desktop
            .dispatch(key(KeyCode::Backspace))
            .await
            .map_err(failure)?,
    )?;
    prepare(desktop).await?;
    draw_checked(desktop, terminal, false)
}

/// Route preparation through the same public managed input service as keys.
async fn prepare(desktop: &DesktopSession) -> Result<()> {
    let reply = desktop
        .dispatch(InputAction::Prepare {
            width: WIDTH,
            height: HEIGHT,
        })
        .await
        .map_err(failure)?;
    check_reply(reply)
}

/// Build key events before any clock starts.
fn key(code: KeyCode) -> InputAction {
    InputAction::Key(KeyEvent::new(code, KeyModifiers::NONE))
}

/// Editing and preparation must remain local UI operations with no commands.
fn check_reply(reply: InputReply) -> Result<()> {
    require(
        reply.command.is_none()
            && reply.auto_assign.is_none()
            && !reply.quitting,
        "managed edit/Prepare returned a command, assignment or quit",
    )
}

/// Submit unmeasured initialization/reset frames and inspect backend cells.
fn draw_checked(
    desktop: &DesktopSession,
    terminal: &mut Terminal<TestBackend>,
    inserted: bool,
) -> Result<()> {
    terminal
        .draw(|frame| desktop.draw(frame))
        .map_err(failure)?;
    check_frame(terminal, inserted)
}

/// Anchor correctness to the visible draft and the final restored history line.
fn check_frame(terminal: &Terminal<TestBackend>, inserted: bool) -> Result<()> {
    let buffer = terminal.backend().buffer();
    require(
        buffer.area.width == WIDTH && buffer.area.height == HEIGHT,
        "TestBackend frame geometry changed",
    )?;
    let visible = buffer
        .content
        .iter()
        .map(|cell| cell.symbol())
        .collect::<String>();
    require(
        visible.contains(PREFIX),
        "draft prefix is missing from frame",
    )?;
    require(
        visible.contains("BASELINE_x") == inserted,
        "rendered draft does not match the current input/reset",
    )?;
    require(
        visible.contains("history line 079"),
        "fixed history is missing from the prepared frame",
    )
}
