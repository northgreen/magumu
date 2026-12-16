use super::*;
use crate::components::context::ColdFold;
use magumu_context::{FrozenFoldSource, SummarizedProjection};

pub(super) fn freeze(
    session: &Session,
    builder: &ContextBuilder,
    system: &PromptInstructions,
    tools: &[ToolSpec],
    model: &str,
    replay_domain: Option<&str>,
) -> Result<Option<(OwnedSourceWindow, ColdFold)>> {
    let tools = magumu_tools_provider::object::project(tools);
    let mut system = system.clone();
    if let Some(runtime) = system.runtime.as_mut() {
        runtime.tools = tools.iter().map(|tool| tool.name.clone()).collect();
    }
    let reason = magumu_context::frozen_fold_reason(
        builder,
        session,
        &system.assemble(),
        &tools,
        model,
    )?;
    let Some(reason) = reason else {
        return Ok(None);
    };
    let Some(cover) = complete_cover(session)? else {
        return Ok(None);
    };
    let Some((summary, selected)) =
        SummarizedProjection::select(session, replay_domain)
    else {
        return Ok(None);
    };
    if has_ambiguous_tool_annotations(session, &selected) {
        return Ok(None);
    }
    let fold = ColdFold {
        summary,
        reason,
        summaries_count: session.summaries.len(),
        compartments_count: session.recovery.compartments.len(),
    };
    Ok(Some((
        freeze_selected_window(session, cover, selected, None),
        fold,
    )))
}

pub(super) fn oversized_dense_projection(
    session: &Session,
    limit: usize,
) -> Option<usize> {
    let mut content_bytes = 0usize;
    for message in &session.messages {
        content_bytes = content_bytes.saturating_add(message.content.len());
        if content_bytes > limit {
            return Some(content_bytes);
        }
    }
    None
}

pub(super) fn freeze_candidate(
    session: &Session,
    candidate: &Summary,
    previous_epoch: u64,
    replay_domain: Option<&str>,
) -> Result<Option<(OwnedSourceWindow, ColdFold)>> {
    let Some(mut cover) = complete_cover(session)? else {
        return Ok(None);
    };
    let Some((summary, selected)) =
        SummarizedProjection::select_candidate(session, candidate)
    else {
        return Ok(None);
    };
    let summaries: Vec<_> =
        session.summaries.iter().chain([candidate]).collect();
    cover.summaries_digest =
        window_fingerprint(&(&summaries, &session.recovery.compartments))?;
    cover.epoch = previous_epoch;
    let fold = ColdFold {
        summary,
        reason: MaterializationReason::Initial,
        summaries_count: summaries.len(),
        compartments_count: session.recovery.compartments.len(),
    };
    // Select and fingerprint the originals first. Keep the raw preflight when
    // final preparation cannot use this sparse fold for the selected domain.
    let filter_domain = replay_domain.filter(|domain| {
        !session.messages[candidate.start..candidate.end].iter().any(
            |message| {
                message.replay.as_ref().is_some_and(|r| r.domain != *domain)
            },
        ) && !has_ambiguous_tool_annotations(session, &selected)
    });
    let mut window = freeze_selected_window(session, cover, selected, None);
    if let Some(domain) = filter_domain {
        for segment in &mut window.segments {
            crate::model_selection::failover::discard_foreign_replay(
                &mut segment.messages,
                domain,
            );
        }
    }
    window.epoch = previous_epoch;
    window.recovery.materialization_epoch = previous_epoch;
    window.recovery.tool_selection = session.recovery.tool_selection.clone();
    Ok(Some((window, fold)))
}

pub(super) fn complete_cover(
    session: &Session,
) -> Result<Option<OwnedSourceCover>> {
    let state = &session.recovery;
    if state.sources.len() != session.messages.len()
        || state
            .materialized
            .as_ref()
            .is_some_and(|cached| cached.epoch != state.materialization_epoch)
    {
        return Ok(None);
    }
    let mut previous = 0;
    for (ordinal, source) in state.sources.iter().enumerate() {
        let reference = &source.reference;
        if source.ordinal != ordinal
            || reference.session != session.id
            || reference.project != state.project
            || reference.part != SourcePart::Message
            || reference.message <= previous
            || reference.message > state.next_message
        {
            return Ok(None);
        }
        previous = reference.message;
    }
    let source = FrozenFoldSource::from_session(session)?;
    Ok(Some(OwnedSourceCover {
        session: session.id,
        project: state.project.id.clone(),
        context_revision: session.context_revision,
        recovery_revision: state.revision,
        epoch: state.materialization_epoch,
        end: source.source_count,
        source_digest: source.source_digest,
        visibility_digest: source.visibility_digest,
        summaries_digest: source.summaries_digest,
        view: None,
    }))
}

fn has_ambiguous_tool_annotations(
    session: &Session,
    ordinals: &[usize],
) -> bool {
    let mut selected = ordinals
        .iter()
        .filter_map(|&index| tool_key(&session.messages[index]))
        .map(|key| (key, false))
        .collect::<std::collections::BTreeMap<_, _>>();
    if selected.is_empty() {
        return false;
    }
    session.messages.iter().filter_map(tool_key).any(|key| {
        selected
            .get_mut(&key)
            .is_some_and(|seen| std::mem::replace(seen, true))
    })
}

fn tool_key(message: &Message) -> Option<(Id, &str)> {
    if message.role != "tool" {
        return None;
    }
    Some((message.run?, message.call_id.as_deref()?))
}
