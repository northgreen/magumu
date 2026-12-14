//! Resolve a paged result through its original call anchor and execution.
use crate::history_pages::SourceSlice;
use crate::state::Ui;
use magumu_session_api::history::HistoryPresentation;
use magumu_session_api::{Id, ToolCall, ToolExecution};

pub(crate) fn call<'a>(
    ui: &'a Ui,
    slice: SourceSlice<'_>,
) -> Option<&'a ToolCall> {
    let source = &slice.metadata.source;
    let anchor = source.call.as_ref()?;
    let session = ui.snapshot.sessions.get(&source.session)?;
    let index = session
        .recovery
        .sources
        .binary_search_by_key(&anchor.owner, |entry| entry.reference.message)
        .ok()?;
    let entry = &session.recovery.sources[index];
    if entry.reference.project != source.project
        || entry.reference.session != source.session
        || session.recovery.deleted_sources.contains(&anchor.owner)
    {
        return None;
    }
    let call = session
        .messages
        .get(entry.ordinal)?
        .calls
        .get(anchor.slot)?;
    (call.id == anchor.provider_id).then_some(call)
}

pub(crate) fn execution<'a>(
    ui: &'a Ui,
    agent: Id,
    slice: SourceSlice<'_>,
    header: &HistoryPresentation,
) -> Option<&'a ToolExecution> {
    let run = header.run?;
    let id = header.call_id.as_deref()?;
    let origin = call(ui, slice);
    if slice.metadata.source.call.is_some() && origin.is_none() {
        return None;
    }
    if ui
        .snapshot
        .run_sessions
        .get(&run)
        .is_some_and(|session| *session != slice.metadata.source.session)
    {
        return None;
    }
    let mut matches = ui.snapshot.tools.iter().filter(|tool| {
        tool.agent == agent
            && tool.run == run
            && tool.id == id
            && origin.is_none_or(|call| {
                call.id == id
                    && call.name == tool.name
                    && call.arguments == tool.arguments
            })
    });
    let result = matches.next()?;
    matches.next().is_none().then_some(result)
}
