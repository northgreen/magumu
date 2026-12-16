//! Full historical executions are fetched only for an open detail buffer.
use super::{authorized::Authorized, *};
use crate::BufferKind;
use crate::components::{document::ToolRef, tool_presenters};
use crate::history_pages::Error;
use magumu_session_api::{Id, SourceEntry, ToolExecution};

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Request {
    pub(crate) buffer: BufferId,
    agent: Id,
    reference: ToolRef,
    source: SourceEntry,
    revision: (u64, u64, u64),
}

pub(super) enum Entry {
    Bound {
        request: Box<Request>,
        result: Option<Result<Option<Box<tool_presenters::View>>, Error>>,
    },
    Ambiguous {
        agent: Id,
        reference: ToolRef,
    },
}

impl Entry {
    fn target(&self) -> (Id, &ToolRef) {
        match self {
            Self::Bound { request, .. } => (request.agent, &request.reference),
            Self::Ambiguous { agent, reference } => (*agent, reference),
        }
    }
}

fn revision(
    ui: &Ui,
    agent: Id,
    source: &SourceEntry,
) -> Option<(u64, u64, u64)> {
    let session = ui.snapshot.agents.get(&agent)?.session;
    let state = ui.snapshot.sessions.get(&session)?;
    if session != source.reference.session
        || state.recovery.project != source.reference.project
    {
        return None;
    }
    Some((
        state.context_revision,
        ui.snapshot.approval.revision,
        ui.tool_presenters.revision(),
    ))
}

fn visible_source(
    ui: &Ui,
    agent: Id,
    reference: &ToolRef,
) -> Result<Option<SourceEntry>, Error> {
    let view = ui
        .agent_buffers
        .get(&agent)
        .and_then(|buffers| build(ui, buffers.conversation));
    let Some(View::Sources(slices, _)) = view else {
        return Ok(None);
    };
    unique_source(slices.into_iter().filter_map(|(slice, header, _)| {
        (tool::reference(slice, &header).as_ref() == Some(reference))
            .then(|| tool::source(slice))
            .flatten()
    }))
}

/// Match a tool action against the authorized conversation window.
pub(crate) fn matches_visible(ui: &Ui, agent: Id, reference: &ToolRef) -> bool {
    matches!(visible_source(ui, agent, reference), Ok(Some(_)))
}

fn unique_source(
    mut sources: impl Iterator<Item = SourceEntry>,
) -> Result<Option<SourceEntry>, Error> {
    let Some(first) = sources.next() else {
        return Ok(None);
    };
    if sources.any(|source| source != first) {
        return Err(Error::InvalidPage);
    }
    Ok(Some(first))
}

/// Pin the exact visible source when a history detail window opens.
pub(crate) fn bind_visible(
    ui: &mut Ui,
    buffer: BufferId,
    agent: Id,
    reference: &ToolRef,
) {
    if let Some(entry) = entry_for(ui, buffer, agent, reference) {
        invalidate(ui, buffer, true);
        ui.history_pages.details.insert(buffer, entry);
    }
}

fn entry_for(
    ui: &Ui,
    buffer: BufferId,
    agent: Id,
    reference: &ToolRef,
) -> Option<Entry> {
    let source = match visible_source(ui, agent, reference) {
        Ok(source) => source?,
        Err(_) => {
            return Some(Entry::Ambiguous {
                agent,
                reference: reference.clone(),
            });
        }
    };
    let revision = revision(ui, agent, &source)?;
    Some(Entry::Bound {
        request: Box::new(Request {
            buffer,
            agent,
            reference: reference.clone(),
            source,
            revision,
        }),
        result: None,
    })
}

pub(in crate::components) fn reconcile(ui: &mut Ui) {
    let visible: BTreeMap<_, _> = ui
        .desktop
        .arrange(ui.last_area)
        .into_iter()
        .filter_map(|place| {
            let buffer =
                ui.desktop.buffer(ui.desktop.window(place.window)?.buffer)?;
            matches!(buffer.content.kind, BufferKind::Tools | BufferKind::Diff)
                .then_some((
                    buffer.id,
                    (
                        buffer.content.agent?,
                        buffer.content.tool_reference.clone()?,
                    ),
                ))
        })
        .collect();
    let mut entries = std::mem::take(&mut ui.history_pages.details);
    entries.retain(|buffer, entry| {
        let (agent, reference) = entry.target();
        let Some(target) = ui.desktop.buffer(*buffer) else {
            return false;
        };
        if target.content.agent != Some(agent)
            || target.content.tool_reference.as_ref() != Some(reference)
            || !matches!(
                target.content.kind,
                BufferKind::Tools | BufferKind::Diff
            )
        {
            invalidate(ui, *buffer, true);
            return false;
        }
        let Entry::Bound { request, result } = entry else {
            return true;
        };
        let stamp = revision(ui, request.agent, &request.source);
        if result.is_some()
            && (stamp != Some(request.revision)
                || !visible.contains_key(buffer))
        {
            *result = None;
            invalidate(ui, *buffer, true);
        }
        if let Some(stamp) = stamp {
            request.revision = stamp;
        }
        true
    });
    for (buffer, (agent, reference)) in visible {
        if entries.contains_key(&buffer) {
            continue;
        }
        if let Some(entry) = entry_for(ui, buffer, agent, &reference) {
            invalidate(ui, buffer, true);
            entries.insert(buffer, entry);
        }
    }
    ui.history_pages.details = entries;
}

pub(crate) fn bound(ui: &Ui, buffer: BufferId) -> bool {
    ui.history_pages.details.contains_key(&buffer)
}

pub(crate) fn result(
    ui: &Ui,
    buffer: BufferId,
) -> Option<Result<Option<&tool_presenters::View>, String>> {
    let Entry::Bound { request, result } =
        ui.history_pages.details.get(&buffer)?
    else {
        return Some(Err("工具结果对应多个历史来源".into()));
    };
    match revision(ui, request.agent, &request.source) {
        None => return Some(Err("历史来源已变更".into())),
        Some(stamp) if stamp != request.revision => return None,
        Some(_) => {}
    }
    result.as_ref().map(|value| {
        value
            .as_ref()
            .map(Option::as_deref)
            .map_err(ToString::to_string)
    })
}

pub(crate) fn requested(ui: &Ui, buffer: BufferId) -> Option<Request> {
    let Entry::Bound { request, result } =
        ui.history_pages.details.get(&buffer)?
    else {
        return None;
    };
    (result.is_none()
        && revision(ui, request.agent, &request.source)
            == Some(request.revision))
    .then(|| request.as_ref().clone())
}

pub(crate) async fn lookup(
    app: &Application,
    root: &GuestContext,
    request: &Request,
) -> Result<(Authorized, Option<ToolExecution>), Error> {
    let scope = app
        .scope_in(
            root,
            "ui.history_tool_detail",
            vec![
                magumu_session_api::components::history::INTERFACE.into(),
                magumu_session_api::components::history_access::INTERFACE
                    .into(),
                magumu_session_api::components::history_access::tool::INTERFACE
                    .into(),
            ],
        )
        .await
        .map_err(bridge)?;
    let result = composition_compat::in_context(scope.context(), async {
        let provider =
            Authorized::open(app.clone(), request.agent, None).await?;
        let record = provider
            .tool_execution(
                request.source.clone(),
                request.revision.0,
                request.revision.1,
            )
            .await?;
        if record.as_ref().is_some_and(|record| {
            record.agent != request.agent
                || record.run != request.reference.run
                || record.id != request.reference.call
        }) {
            return Err(Error::InvalidPage);
        }
        Ok((provider, record))
    })
    .await;
    let cleanup = scope.close().await.map_err(bridge);
    result.and_then(|record| cleanup.map(|_| record))
}

pub(crate) async fn confirm(
    app: &Application,
    root: &GuestContext,
    provider: &Authorized,
    request: &Request,
) -> Result<(), Error> {
    let scope = app
        .scope_in(
            root,
            "ui.history_tool_confirm",
            vec![
                magumu_session_api::components::history_access::INTERFACE
                    .into(),
            ],
        )
        .await
        .map_err(bridge)?;
    let confirmed = composition_compat::in_context(
        scope.context(),
        provider.confirm_sources(vec![request.source.clone()]),
    )
    .await;
    let cleanup = scope.close().await.map_err(bridge);
    confirmed.and(cleanup)
}

fn bridge(error: composition_compat::Error) -> Error {
    Error::Transport(magumu_session_api::Error::Protocol(error.to_string()))
}

pub(crate) fn complete(
    ui: &mut Ui,
    request: Request,
    output: Result<Option<tool_presenters::View>, Error>,
) {
    let target = ui.desktop.buffer(request.buffer).is_some_and(|buffer| {
        matches!(buffer.content.kind, BufferKind::Tools | BufferKind::Diff)
            && buffer.content.agent == Some(request.agent)
            && buffer.content.tool_reference.as_ref()
                == Some(&request.reference)
    });
    let shown = target
        && ui.desktop.arrange(ui.last_area).into_iter().any(|place| {
            ui.desktop
                .window(place.window)
                .is_some_and(|window| window.buffer == request.buffer)
        });
    if !shown || requested(ui, request.buffer).as_ref() != Some(&request) {
        return;
    }
    let Some(Entry::Bound { result, .. }) =
        ui.history_pages.details.get_mut(&request.buffer)
    else {
        return;
    };
    *result = Some(output.map(|view| view.map(Box::new)));
    ui.projection_cache.remove(&request.buffer);
    ui.content_generation = ui.content_generation.wrapping_add(1);
}

#[cfg(test)]
mod tests {
    use super::*;
    use magumu_session_api::{ProjectIdentity, SourcePart, SourceRef};

    #[test]
    fn duplicate_slices_share_a_source_but_distinct_results_do_not() {
        let source = SourceEntry {
            reference: SourceRef {
                project: ProjectIdentity { id: "p".into() },
                session: 1,
                message: 2,
                part: SourcePart::Message,
                call: None,
                digest: 3,
            },
            ordinal: 1,
        };
        assert_eq!(
            unique_source([source.clone(), source.clone()].into_iter())
                .unwrap(),
            Some(source.clone())
        );
        let mut replacement = source.clone();
        replacement.reference.digest += 1;
        assert!(matches!(
            unique_source([source, replacement].into_iter()),
            Err(Error::InvalidPage)
        ));
    }
}
