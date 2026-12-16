//! 只借用当前缓存片段；旧存储展示头通过稳定来源映射校对。
use super::*;
use crate::history_pages::SourceSlice;
use magumu_session_api::history::{HistoryPresentation, MessageMetadata};
use std::borrow::Cow;

pub(crate) type DisplaySource<'a> = (
    SourceSlice<'a>,
    Cow<'a, HistoryPresentation>,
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
            let header = presentation(ui, slice.metadata)?;
            let tool = c
                .visible
                .tools
                .get(&slice.metadata.source.message)
                .filter(|tool| {
                    c.visible.tool_revision == Some(c.revision.0)
                        && super::tool::reference(slice, &header)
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

fn presentation<'a>(
    ui: &Ui,
    metadata: &'a MessageMetadata,
) -> Option<Cow<'a, HistoryPresentation>> {
    if let Some(header) = &metadata.presentation {
        return Some(Cow::Borrowed(header));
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
    Some(Cow::Owned(HistoryPresentation::from_message(message)))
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

#[cfg(test)]
mod tests {
    use super::*;
    use magumu_session_api::{Message, ProjectIdentity, SourcePart, SourceRef};

    #[test]
    fn paged_header_is_borrowed_without_a_snapshot_source_ledger() {
        let mut metadata = MessageMetadata {
            presentation: Some(HistoryPresentation::from_message(
                &Message::text("assistant", ""),
            )),
            source: SourceRef {
                project: ProjectIdentity {
                    id: "history".into(),
                },
                session: 42,
                message: 3,
                part: SourcePart::Message,
                call: None,
                digest: 4,
            },
            ordinal: 2,
            entity_version: 1,
            created_at: 1,
        };
        let ui = Ui::new(Default::default());
        assert!(matches!(
            presentation(&ui, &metadata),
            Some(Cow::Borrowed(header)) if std::ptr::eq(
                header,
                metadata.presentation.as_ref().unwrap()
            )
        ));
        metadata.presentation = None;
        assert!(presentation(&ui, &metadata).is_none());
    }
}
