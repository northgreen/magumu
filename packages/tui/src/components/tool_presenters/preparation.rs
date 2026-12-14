//! 单次Prepare按预算串行调用扩展，CPU排版和原始记录编码交给计算池；故障与成功同样缓存
use super::*;
use crate::scene::text::Line;
use crate::{BufferKind, components::document::ToolRef};

pub(in crate::components) async fn prepare(
    app: &Application,
    root: &GuestContext,
    state: &Rc<RefCell<crate::Ui>>,
    changes: &watch::Sender<u64>,
) -> Result<()> {
    let started = std::time::Instant::now();
    let (directory, specs) = {
        let ui = state.borrow();
        let issued = ui.tool_presenters.bindings.borrow();
        (
            ui.tool_presenters.clone(),
            ui.snapshot
                .catalog
                .iter()
                .filter(|spec| !issued.contains(&bindings::interface(spec)))
                .cloned()
                .collect(),
        )
    };
    bindings::ensure(app, root, &directory, specs).await?;
    let catalog = state.borrow().snapshot.catalog.clone();
    official::ensure(app, root, &directory, &catalog).await?;
    let pending = requests(state, app);
    for (source, mode) in pending {
        if started.elapsed() > Duration::from_millis(150) {
            changes
                .send_modify(|revision| *revision = revision.wrapping_add(1));
            break;
        }
        let entry = directory.entry(app, &source);
        let owner = entry.as_ref().map(|entry| entry.owner.identity());
        let (blocks, error) = match &entry {
            Some(entry) => match project(app, root, entry, &source, mode).await
            {
                Ok(blocks) => (Some(blocks), None),
                Err(error) => (None, Some(error.to_string())),
            },
            None => (None, None),
        };
        let input = source.clone();
        let (blocks, raw) = tokio::task::spawn_blocking(move || {
            let blocks =
                blocks.unwrap_or_else(|| ToolPresenter::blocks(&input, mode));
            let raw = if mode == Mode::Detail {
                serde_json::to_string_pretty(&input).map(|raw| {
                    raw.lines()
                        .map(|line| Line::raw(crate::render::safe(line)))
                        .collect::<Vec<_>>()
                })?
            } else {
                vec![]
            };
            Ok::<_, Error>((blocks, raw))
        })
        .await
        .map_err(bridge)??;
        let mut ui = state.borrow_mut();
        let current_owner = ui
            .tool_presenters
            .entry(app, &source)
            .map(|entry| entry.owner.identity());
        if current_owner != owner
            || !ui
                .snapshot
                .tools
                .iter()
                .any(|execution| execution == &source)
        {
            continue;
        }
        let key = (source.run, source.id.clone());
        if mode == Mode::Compact {
            ui.tool_cards.borrow_mut().remove(&ToolRef {
                run: source.run,
                call: source.id.clone(),
            });
        }
        let cache = if mode == Mode::Compact {
            &mut ui.tool_views
        } else {
            &mut ui.tool_details
        };
        cache.insert(
            key,
            View {
                source,
                owner,
                blocks: Some(blocks),
                error,
                raw: raw.into(),
            },
        );
        // 卡片会共享终态投影；有限工作缓存只保留最近调用，历史原文仍在权威快照里
        while cache.len() > 256 {
            cache.pop_first();
        }
        ui.content_generation = ui.content_generation.wrapping_add(1);
    }
    Ok(())
}
fn requests(
    state: &Rc<RefCell<crate::Ui>>,
    app: &Application,
) -> Vec<(ToolExecution, Mode)> {
    let ui = state.borrow();
    let mut agents = std::collections::BTreeSet::new();
    let mut details = std::collections::BTreeSet::new();
    let mut history = std::collections::BTreeSet::new();
    for placement in ui.desktop.arrange(ui.last_area) {
        let Some(buffer) = ui
            .desktop
            .window(placement.window)
            .and_then(|window| ui.desktop.buffer(window.buffer))
        else {
            continue;
        };
        match buffer.content.kind {
            BufferKind::Conversation => {
                if let Some(agent) = buffer.content.agent {
                    agents.insert(agent);
                    if let Some(super::super::history_pages::View::Sources(
                        slices,
                        _,
                    )) = super::super::history_pages::build(&ui, buffer.id)
                    {
                        for (slice, header) in slices {
                            if header.role == "tool"
                                && let Some(source) =
                                    super::super::history_pages::tool::execution(
                                        &ui, agent, slice, &header,
                                    )
                            {
                                history.insert((source.run, source.id.clone()));
                            }
                        }
                    }
                }
            }
            BufferKind::Tools | BufferKind::Diff => {
                if let Some(reference) = &buffer.content.tool_reference {
                    details.insert(reference.clone());
                }
            }
            _ => {}
        }
    }
    let mut pending = Vec::new();
    for source in ui.snapshot.tools.iter().rev() {
        let key = (source.run, source.id.clone());
        let reference = ToolRef {
            run: source.run,
            call: source.id.clone(),
        };
        let owner = ui
            .tool_presenters
            .entry(app, source)
            .map(|entry| entry.owner.identity());
        for mode in [Mode::Detail, Mode::Compact] {
            let wanted = if mode == Mode::Detail {
                details.contains(&reference)
            } else {
                agents.contains(&source.agent)
                    && (history.contains(&key)
                        || source.finished_ms.is_none()
                        || source.state == "awaiting_batch"
                        || !super::super::history_pages::managed_agent(
                            &ui,
                            source.agent,
                        ))
                    && !ui.tool_cards.borrow().contains_key(&reference)
            };
            let cache = if mode == Mode::Detail {
                &ui.tool_details
            } else {
                &ui.tool_views
            };
            if wanted
                && !cache.get(&key).is_some_and(|view| {
                    view.owner == owner && view.source == *source
                })
            {
                pending.push((source.clone(), mode));
            }
        }
        if pending.len() >= 256 {
            break;
        }
    }
    pending
}
