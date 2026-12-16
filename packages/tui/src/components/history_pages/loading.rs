//! 历史查询沿原应用的 UI 子 Scope 执行，完成后只提交原 Buffer 代次。
use super::*;
use crate::history_pages::{Completed, Error, Provider, Request, RequestState};
use magumu_session_api::history::PageBudget;

pub(super) struct Loaded {
    pub(super) visible: Visible,
    pub(super) fresh: bool,
    pub(super) intent: Intent,
}

#[allow(clippy::too_many_arguments)] // 分页任务需携带完整 UI 上下文。
pub(super) fn spawn(
    app: Application,
    root: GuestContext,
    state: Rc<RefCell<Ui>>,
    changes: tokio::sync::watch::Sender<u64>,
    buffer: BufferId,
    epoch: u64,
    intent: Intent,
    cancel: CancellationToken,
) -> JoinHandle<()> {
    tokio::task::spawn_local(async move {
        let mut output = Err(Error::Retired);
        for _ in 0..3 {
            output = execute(
                &app,
                &root,
                &state,
                buffer,
                epoch,
                intent,
                cancel.clone(),
            )
            .await;
            if !matches!(
                &output,
                Err(Error::Transport(
                    magumu_session_api::Error::Conflict { .. }
                ))
            ) {
                break;
            }
        }
        apply(&mut state.borrow_mut(), buffer, epoch, output);
        super::super::desktop::touch(&changes);
    })
}

fn bridge(error: composition_compat::Error) -> Error {
    Error::Transport(magumu_session_api::Error::Protocol(error.to_string()))
}

async fn execute(
    app: &Application,
    root: &GuestContext,
    state: &Rc<RefCell<Ui>>,
    buffer: BufferId,
    epoch: u64,
    intent: Intent,
    cancel: CancellationToken,
) -> Result<Loaded, Error> {
    let scope = app
        .scope_in(
            root,
            "ui.history_pages",
            vec![
                magumu_session_api::components::history::INTERFACE.into(),
                magumu_session_api::components::history_access::INTERFACE
                    .into(),
                magumu_session_api::components::history_access::presentation::INTERFACE
                    .into(),
                magumu_session_api::components::history_access::tool::INTERFACE
                    .into(),
            ],
        )
        .await
        .map_err(bridge)?;
    let result = composition_compat::in_context(scope.context(), async {
        let (agent, previous) = {
            let mut ui = state.borrow_mut();
            let agent = ui
                .desktop
                .buffer(buffer)
                .and_then(|buffer| buffer.content.agent)
                .ok_or(Error::Retired)?;
            let c = current(&mut ui, buffer, epoch)?;
            let previous = if intent.fresh() {
                None
            } else {
                c.cache
                    .as_ref()
                    .map(HistoryPages::frozen_view)
                    .transpose()?
            };
            (agent, previous)
        };
        let client = match super::authorized::Authorized::open(
            app.clone(),
            agent,
            previous,
        )
        .await
        {
            Ok(client) => client,
            Err(Error::History(
                magumu_session_api::history::HistoryError::MissingSource,
            )) if intent.fresh()
                && current(&mut state.borrow_mut(), buffer, epoch)?
                    .revision
                    .1
                    == 0 =>
            {
                return Ok(Loaded {
                    visible: Visible::default(),
                    fresh: true,
                    intent,
                });
            }
            Err(error) => return Err(error),
        };
        window::load(state, buffer, epoch, intent, &client).await
    });
    let result = tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(Error::Retired),
        result = result => result,
    };
    let cleanup = scope.close().await.map_err(bridge);
    let loaded = result?;
    cleanup?;
    Ok(loaded)
}

pub(super) fn current(
    ui: &mut Ui,
    buffer: BufferId,
    epoch: u64,
) -> Result<&mut Controller, Error> {
    ui.history_pages
        .entries
        .get_mut(&buffer)
        .filter(|controller| controller.epoch == epoch)
        .ok_or(Error::Retired)
}

pub(super) async fn fetch(
    state: &Rc<RefCell<Ui>>,
    buffer: BufferId,
    epoch: u64,
    request: Request,
    provider: &dyn Provider,
    fresh: bool,
    budget: PageBudget,
) -> Result<PageId, Error> {
    let pending = {
        let mut ui = state.borrow_mut();
        current(&mut ui, buffer, epoch)?
            .read_cache(fresh)?
            .request(request, budget, false)?
    };
    let job = match pending {
        RequestState::Ready(id) => return Ok(id),
        RequestState::Pending { job: Some(job), .. } => job,
        RequestState::Pending { job: None, .. } => {
            return Err(Error::History(
                magumu_session_api::history::HistoryError::Busy,
            ));
        }
    };
    let completion = job.execute(provider).await;
    let mut ui = state.borrow_mut();
    match current(&mut ui, buffer, epoch)?
        .read_cache(fresh)?
        .complete(completion)?
    {
        Completed::Ready(id) => Ok(id),
        Completed::Stale => Err(Error::Retired),
    }
}

fn apply(
    ui: &mut Ui,
    buffer: BufferId,
    epoch: u64,
    output: Result<Loaded, Error>,
) {
    let Ok(c) = current(ui, buffer, epoch) else {
        return;
    };
    c.loading = false;
    if c.intent.is_some_and(Intent::fresh) {
        c.candidate = None;
        return;
    }
    if matches!(&output, Ok(loaded) if matches!(loaded.intent, Intent::Refresh))
        && !c.follow
    {
        c.candidate = None;
        return;
    }
    let loaded = match output.and_then(|loaded| {
        if !loaded.visible.slices.is_empty() {
            c.read_cache(loaded.fresh)?
                .set_visible(&loaded.visible.ids())?;
        }
        Ok(loaded)
    }) {
        Ok(loaded) => loaded,
        Err(error) => {
            c.candidate = None;
            c.cache = None;
            c.visible = Visible::default();
            c.scrolling.clear();
            c.projected = None;
            c.error = Some(error.to_string());
            ui.message = format!("历史读取失败：{error}");
            invalidate(ui, buffer, true);
            return;
        }
    };
    if loaded.fresh {
        c.cache = c.candidate.take();
    }
    c.error = None;
    c.visible = loaded.visible;
    if matches!(loaded.intent, Intent::Tail | Intent::Refresh) {
        c.unseen = matches!(c.intent, Some(Intent::Refresh));
    }
    for id in &c.visible.slices {
        let Some(slice) = c
            .cache
            .as_ref()
            .and_then(|cache| cache.slice(id.metadata, id.body).ok())
        else {
            continue;
        };
        tracing::info!(
            event = "tui_history_page_ready",
            buffer = buffer.0,
            generation = epoch,
            message = slice.metadata.source.message,
            ordinal = slice.metadata.ordinal,
            body_offset = slice.body_offset,
            page_bytes = slice.bytes.len(),
            "历史来源页已提交"
        );
    }
    let seek = matches!(loaded.intent, Intent::Head | Intent::Tail);
    let follow = c.follow;
    if seek {
        c.scrolling.clear();
        c.projected = None;
    }
    ui.projection_cache.remove(&buffer);
    if !seek {
        return;
    }
    let windows: Vec<_> = ui
        .desktop
        .windows()
        .filter(|window| window.buffer == buffer)
        .map(|w| w.id)
        .collect();
    for window in windows {
        // Only an explicit seek replaces the viewport coordinate space.
        ui.finish_scroll(window);
        ui.scroll_bounds.remove(&window);
        if let Ok(view) = ui.desktop.viewport_mut(window) {
            view.follow = follow;
            view.scroll = if follow { u16::MAX } else { 0 };
        }
    }
}
