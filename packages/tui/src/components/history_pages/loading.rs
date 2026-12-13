//! 历史查询沿原应用的 UI 子 Scope 执行，完成后只提交原 Buffer 代次。
use super::*;
use crate::history_pages::{Completed, Error, Provider, Request, RequestState};
use magumu_session_api::history::PageBudget;

struct Loaded {
    metadata: PageId,
    body: Option<PageId>,
    tail: bool,
    backwards: bool,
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
        let output =
            execute(&app, &root, &state, buffer, epoch, intent, cancel).await;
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
            let previous = if matches!(intent, Intent::Head | Intent::Tail) {
                None
            } else {
                c.cache
                    .as_ref()
                    .map(HistoryPages::frozen_view)
                    .transpose()?
            };
            (agent, previous)
        };
        let client =
            super::authorized::Authorized::open(app.clone(), agent, previous)
                .await?;
        load(state, buffer, epoch, intent, &client).await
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

fn current(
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

async fn load(
    state: &Rc<RefCell<Ui>>,
    buffer: BufferId,
    epoch: u64,
    intent: Intent,
    provider: &super::authorized::Authorized,
) -> Result<Loaded, Error> {
    if matches!(intent, Intent::Head | Intent::Tail) {
        let source = current(&mut state.borrow_mut(), buffer, epoch)?
            .scope
            .clone();
        let view = provider.latest(source).await?;
        let mut ui = state.borrow_mut();
        let c = current(&mut ui, buffer, epoch)?;
        match &mut c.cache {
            Some(cache) if cache.frozen_view()? == view => {}
            Some(cache) => cache.rebind(buffer.0, view)?,
            None => c.cache = Some(HistoryPages::new(LIMITS, buffer.0, view)?),
        }
    }
    let (metadata, position, backwards) = match &intent {
        Intent::Body(position, backwards) => {
            let id = current(&mut state.borrow_mut(), buffer, epoch)?
                .active
                .ok_or(Error::MissingPage)?
                .0;
            (id, position.clone(), *backwards)
        }
        _ => {
            let request = match intent {
                Intent::Head => Request::Window {
                    anchor: None,
                    backwards: false,
                },
                Intent::Tail => Request::tail(),
                Intent::Adjacent(backwards) => {
                    let mut ui = state.borrow_mut();
                    let c = current(&mut ui, buffer, epoch)?;
                    let id = c.active.ok_or(Error::MissingPage)?.0;
                    c.cache
                        .as_ref()
                        .ok_or(Error::MissingPage)?
                        .adjacent(id, backwards)?
                        .ok_or(Error::MissingPage)?
                }
                Intent::Body(..) => unreachable!(),
            };
            let id =
                fetch(state, buffer, epoch, request, provider, true).await?;
            (
                id,
                crate::history_pages::BodyPosition::start(),
                matches!(intent, Intent::Adjacent(true)),
            )
        }
    };
    // 即使目录页命中缓存，也从该页选当前来源，避免沿用上一页授权。
    let message = {
        let mut ui = state.borrow_mut();
        let c = current(&mut ui, buffer, epoch)?;
        let items = c
            .cache
            .as_ref()
            .ok_or(Error::MissingPage)?
            .metadata(metadata)?;
        provider.select(items.first())?
    };
    let body = match message {
        Some(message) => Some(
            fetch(
                state,
                buffer,
                epoch,
                Request::Body { message, position },
                provider,
                false,
            )
            .await?,
        ),
        None => None,
    };
    // 缓存命中同样走实时授权，失效时正文不进入渲染副本。
    provider.confirm().await?;
    Ok(Loaded {
        metadata,
        body,
        backwards,
        tail: matches!(intent, Intent::Tail),
    })
}

async fn fetch(
    state: &Rc<RefCell<Ui>>,
    buffer: BufferId,
    epoch: u64,
    request: Request,
    provider: &dyn Provider,
    metadata: bool,
) -> Result<PageId, Error> {
    let budget = PageBudget {
        items: if metadata { 1 } else { 16 },
        bytes: if metadata { 16 * 1024 } else { 64 * 1024 },
    };
    let pending = {
        let mut ui = state.borrow_mut();
        current(&mut ui, buffer, epoch)?
            .cache
            .as_mut()
            .ok_or(Error::MissingPage)?
            .request(request, budget, true)?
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
        .cache
        .as_mut()
        .ok_or(Error::MissingPage)?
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
    let loaded = match output {
        Ok(loaded) => loaded,
        Err(error) => {
            c.error = Some(error.to_string());
            ui.message = format!("历史读取失败：{error}");
            invalidate(ui, buffer, false);
            return;
        }
    };
    let mut visible = vec![loaded.metadata];
    visible.extend(loaded.body);
    if let Some(cache) = &mut c.cache
        && let Err(error) = cache.set_visible(&visible)
    {
        c.error = Some(error.to_string());
        return;
    }
    c.active = loaded.body.map(|body| (loaded.metadata, body));
    c.tail = loaded.tail;
    c.error = None;
    let restored = c.active.and_then(|(metadata, body)| {
        let slice = c.cache.as_ref()?.slice(metadata, body).ok()?;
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
        let anchor = c.anchor.as_ref()?;
        if anchor.source.message != slice.metadata.source.message
            || anchor.source.digest != slice.metadata.source.digest
        {
            return None;
        }
        let offset =
            usize::try_from(anchor.body_offset.checked_sub(slice.body_offset)?)
                .ok()?;
        let prefix = slice.bytes.get(..offset)?;
        let row = prefix.iter().filter(|byte| **byte == b'\n').count() + 1;
        Some(
            row.saturating_sub(anchor.screen_row as usize)
                .min(u16::MAX as usize) as u16,
        )
    });
    let windows: Vec<_> = ui
        .desktop
        .windows()
        .filter(|window| window.buffer == buffer)
        .map(|w| w.id)
        .collect();
    for window in windows {
        if let Ok(view) = ui.desktop.viewport_mut(window) {
            view.follow = loaded.tail;
            view.scroll = if let Some(row) = restored {
                row
            } else if loaded.tail || loaded.backwards {
                u16::MAX
            } else {
                0
            };
        }
    }
    ui.message = "历史页已就绪 · 滚动继续读取 · Home/End 定位".into();
    invalidate(ui, buffer, false);
}
