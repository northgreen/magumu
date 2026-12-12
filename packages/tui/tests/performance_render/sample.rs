//! The public UI domain owns all mutable Desktop/terminal/cache state.

use super::{
    Result,
    counters::Counters,
    failure, finish,
    measurement::{self, CallSamples},
    report::{Collection, WARMUP},
    require, workload,
};
use composition_host::Application;
use futures_util::FutureExt;
use magumu_session_api::Snapshot;
use magumu_tui::{
    Bindings,
    components::{DesktopSession, InputAction, InputReply},
    scene::statistics,
};
use ratatui::{Terminal, backend::TestBackend};
use serde_json::json;
use std::panic::AssertUnwindSafe;

pub(super) async fn run(
    app: Application,
    snapshot: Snapshot,
    samples: usize,
) -> Result<Collection> {
    let desktop = DesktopSession::mount_in_application(
        app.clone(),
        Bindings::default(),
        snapshot.clone(),
    )
    .await
    .map_err(failure)?;
    require(
        desktop.owner_context().belongs_to(&app.runtime()),
        "render desktop scope belongs to another runtime",
    )?;
    let result = AssertUnwindSafe(exercise(&desktop, &snapshot, samples))
        .catch_unwind()
        .await
        .unwrap_or_else(|payload| {
            let message = payload
                .downcast_ref::<String>()
                .map(String::as_str)
                .or_else(|| payload.downcast_ref::<&str>().copied())
                .unwrap_or("unknown panic payload");
            Err(failure(format!("render sample panicked: {message}")))
        });
    let mut collection =
        finish(result, desktop.close().await.map_err(failure))?;
    collection.verified("desktop_scope_closed");
    collection.verified("managed_parser_and_highlighter_checked");
    collection.verified("cached_prepare_avoids_parser_and_syntax_requests");
    collection.verified("draw_is_read_only_for_parser_and_highlighter");
    collection.verified("rendered_sample_identity_visible");
    collection.verified("managed_scope_authorization_checked");
    Ok(collection)
}

async fn exercise(
    desktop: &DesktopSession,
    template: &Snapshot,
    samples: usize,
) -> Result<Collection> {
    let mut terminal =
        Terminal::new(TestBackend::new(workload::WIDTH, workload::HEIGHT))
            .map_err(failure)?;
    prepare_passes(desktop, 3).await?;
    draw(desktop, &mut terminal)?;
    let mut collection = Collection::default();
    for lines in workload::CODE_LINES {
        eprintln!(
            "render baseline: {lines} Rust lines, {samples} changed/cache/draw samples"
        );
        collection.series.extend(
            sample_size(desktop, template, &mut terminal, lines, samples)
                .await?,
        );
    }
    collection.workload.insert("render".into(), json!({
        "entry": "DesktopSession managed Snapshot and Prepare + Terminal.draw",
        "syntax": "real magumu_syntax_engine::Syntax component on original Application",
        "code_lines": workload::CODE_LINES, "messages": 1, "code_fences": 1,
        "width": workload::WIDTH, "height": workload::HEIGHT,
        "markdown": "heading; emphasis; inline code; tasks; table; Rust fence; sample marker",
        "changed_prepare_passes": 3, "cached_prepare_passes": 1,
        "reset": "owned changed Snapshot dispatch outside the measured Prepare",
        "changed_state": "same Desktop owner; new source per sample; warm engine",
        "cached_state": "same source, owner, provider generation and width",
        "draw": "new prepared frame, then unchanged frame; TestBackend diff included",
        "counters": "public scene.statistics and DesktopSession.cache_usage",
        "allocation_meter": "isolated process-global System allocator",
    }));
    Ok(collection)
}

async fn sample_size(
    desktop: &DesktopSession,
    template: &Snapshot,
    terminal: &mut Terminal<TestBackend>,
    lines: usize,
    samples: usize,
) -> Result<Vec<super::report::Series>> {
    let prefix = format!("render.rust_lines_{lines}");
    let mut cold = CallSamples::new(
        &format!("{prefix}.changed_prepare"),
        "three managed Prepare passes after changed Markdown facts",
        samples,
    );
    let mut warm = CallSamples::new(
        &format!("{prefix}.cached_prepare"),
        "one unchanged-source managed Prepare; parser and syntax cache hit",
        samples,
    );
    let mut changed_draw = CallSamples::new(
        &format!("{prefix}.changed_draw"),
        "Terminal.draw of changed prepared frame; TestBackend diff included",
        samples,
    );
    let mut cached_draw = CallSamples::new(
        &format!("{prefix}.cached_draw"),
        "Terminal.draw of identical prepared frame; TestBackend diff included",
        samples,
    );
    let mut counters = Counters::new(&prefix, samples);
    for round in 0..samples + WARMUP {
        let sequence = round + 1;
        let snapshot = workload::changed(template, sequence, lines)?;
        check_reply(
            desktop
                .dispatch(InputAction::Snapshot(Box::new(snapshot)))
                .await
                .map_err(failure)?,
        )?;
        let before = statistics::snapshot();
        let (observation, result) =
            measurement::measure(prepare_passes(desktop, 3)).await;
        result?;
        counters.changed(round, before, statistics::snapshot())?;
        cold.record(round, observation);
        let before = statistics::snapshot();
        let (observation, result) =
            measurement::measure(prepare_passes(desktop, 1)).await;
        result?;
        counters.cached(round, before, statistics::snapshot())?;
        warm.record(round, observation);
        sample_draw(
            desktop,
            terminal,
            round,
            sequence,
            lines,
            &mut changed_draw,
        )
        .await?;
        sample_draw(
            desktop,
            terminal,
            round,
            sequence,
            lines,
            &mut cached_draw,
        )
        .await?;
        counters.cache(round, desktop)?;
    }
    let mut series = cold.into_series();
    series.extend(warm.into_series());
    series.extend(changed_draw.into_series());
    series.extend(cached_draw.into_series());
    series.extend(counters.into_series());
    Ok(series)
}

async fn prepare_passes(desktop: &DesktopSession, passes: usize) -> Result<()> {
    for _ in 0..passes {
        check_reply(
            desktop
                .dispatch(InputAction::Prepare {
                    width: workload::WIDTH,
                    height: workload::HEIGHT,
                })
                .await
                .map_err(failure)?,
        )?;
    }
    Ok(())
}

async fn sample_draw(
    desktop: &DesktopSession,
    terminal: &mut Terminal<TestBackend>,
    round: usize,
    sequence: usize,
    lines: usize,
    measurements: &mut CallSamples,
) -> Result<()> {
    let before = statistics::snapshot();
    let (observation, result) =
        measurement::measure(async { draw(desktop, terminal) }).await;
    result?;
    let after = statistics::snapshot();
    require(
        before.markdown == after.markdown
            && before.highlight == after.highlight,
        "read-only drawing parsed or highlighted source",
    )?;
    let visible = terminal
        .backend()
        .buffer()
        .content
        .iter()
        .map(|cell| cell.symbol())
        .collect::<String>();
    require(
        visible.contains(&workload::marker(sequence, lines)),
        "prepared frame does not display the current sample marker",
    )?;
    measurements.record(round, observation);
    Ok(())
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

fn check_reply(reply: InputReply) -> Result<()> {
    require(
        reply.command.is_none()
            && reply.auto_assign.is_none()
            && !reply.quitting,
        "render preparation unexpectedly submitted business work or quit",
    )
}
