//! 只借用当前缓存片段；旧存储展示头通过稳定来源映射校对。
use super::*;
use crate::history_pages::SourceSlice;
use magumu_session_api::history::{HistoryPresentation, MessageMetadata};

pub(crate) enum View<'a> {
    Memory,
    Loading,
    Empty,
    Failed(&'a str),
    Sources(Vec<(SourceSlice<'a>, HistoryPresentation)>, bool),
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
            let header = presentation(ui, slice.metadata)?;
            Some((slice, header))
        })
        .collect::<Option<Vec<_>>>();
    Some(match slices {
        Some(slices) => View::Sources(slices, c.unseen),
        None => View::Failed("来源页或展示头无效，请 Home/End 重新定位"),
    })
}

fn presentation(
    ui: &Ui,
    metadata: &MessageMetadata,
) -> Option<HistoryPresentation> {
    if let Some(header) = &metadata.presentation {
        return Some(header.clone());
    }
    let session = ui.snapshot.sessions.get(&metadata.source.session)?;
    let ordinal = usize::try_from(metadata.ordinal).ok()?;
    let entry = session.recovery.sources.get(ordinal)?;
    if entry.reference.message != metadata.source.message
        || entry.reference.project != metadata.source.project
        || entry.reference.session != metadata.source.session
        || entry.reference.digest != metadata.source.digest
    {
        return None;
    }
    let message = session.messages.get(entry.ordinal)?;
    if message.role.len() > 64
        || message.call_id.as_ref().is_some_and(|id| id.len() > 1024)
    {
        return None;
    }
    Some(HistoryPresentation::from_message(message))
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
        if slices.iter().any(|(_, header)| header.role == "assistant" && header.run == Some(run)))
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
        .filter_map(|(slice, header)| {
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
