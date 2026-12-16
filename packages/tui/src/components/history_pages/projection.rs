//! Borrow display headers and bodies from the authorized page cache.
use super::*;
use crate::history_pages::SourceSlice;
use magumu_session_api::history::HistoryPresentation;

pub(crate) type DisplaySource<'a> = (
    SourceSlice<'a>,
    &'a HistoryPresentation,
    Option<&'a tool::Presentation>,
);

pub(crate) enum View<'a> {
    Memory,
    Loading,
    Empty,
    Failed(&'a str),
    Sources(Vec<DisplaySource<'a>>, bool),
}

pub(crate) fn managed_agent(ui: &Ui, agent: magumu_session_api::Id) -> bool {
    let Some(agent) = ui.snapshot.agents.get(&agent) else {
        return false;
    };
    ui.history_pages
        .entries
        .values()
        .any(|c| c.scope.session == agent.session && !c.memory)
}

pub(crate) fn build(ui: &Ui, buffer: BufferId) -> Option<View<'_>> {
    let c = ui.history_pages.entries.get(&buffer)?;
    if c.memory {
        return Some(View::Memory);
    }
    if let Some(error) = &c.error {
        return Some(View::Failed(error));
    }
    if c.visible.slices.is_empty() {
        return Some(if c.loading {
            View::Loading
        } else {
            View::Empty
        });
    }
    let Some(cache) = &c.cache else {
        return Some(View::Loading);
    };
    let slices = c
        .visible
        .slices
        .iter()
        .map(|id| {
            let slice = cache.slice(id.metadata, id.body).ok()?;
            let header = slice.metadata.presentation.as_ref()?;
            let tool = c
                .visible
                .tools
                .get(&slice.metadata.source.message)
                .filter(|tool| {
                    c.visible.tool_revision == Some(c.revision.0)
                        && super::tool::reference(slice, header)
                            .is_some_and(|reference| reference.run == tool.run)
                })
                .map(Rc::as_ref);
            Some((slice, header, tool))
        })
        .collect::<Option<Vec<_>>>();
    Some(match slices {
        Some(slices) => View::Sources(slices, c.unseen),
        None => View::Failed("来源页或展示头无效，请 Home/End 重新定位"),
    })
}

pub(crate) fn at_tail(ui: &Ui, buffer: BufferId) -> bool {
    ui.history_pages
        .entries
        .get(&buffer)
        .is_none_or(|c| c.memory || c.follow)
}

pub(crate) fn archived(
    ui: &Ui,
    buffer: BufferId,
    run: magumu_session_api::Id,
) -> bool {
    matches!(build(ui, buffer), Some(View::Sources(slices, _))
        if slices.iter().any(|(_, header, _)| header.role == "assistant" && header.run == Some(run)))
}

pub(crate) fn markdown_sources(
    ui: &Ui,
    agent: magumu_session_api::Id,
) -> Vec<crate::render::markdown::Source> {
    let Some(buffer) = ui.agent_buffers.get(&agent) else {
        return Vec::new();
    };
    let Some(View::Sources(slices, _)) = build(ui, buffer.conversation) else {
        return Vec::new();
    };
    slices
        .into_iter()
        .filter_map(|(slice, header, _)| {
            if header.role != "assistant" {
                return None;
            }
            Some(crate::render::markdown::Source {
                owner: ui.diagram_cache_owner,
                text: std::str::from_utf8(slice.bytes).ok()?.to_owned(),
                live: false,
                run: header.run,
            })
        })
        .collect()
}
