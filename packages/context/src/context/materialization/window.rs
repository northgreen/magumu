//! 绝对来源片段上的普通物化重放。
use super::*;
use crate::window::{PrepareWindowInput, SourceWindow, WindowFailure};
use crate::{ContextBuilder, ContextBuilderExt, RecoveryError, SourceEntry};
type WindowResult<T> = std::result::Result<T, WindowFailure>;

#[cfg(test)]
mod tests;

/// 旧 Session 入口只借用原文与目录，复用分页重放算法。
pub(super) fn replay_session(
    builder: &AlgorithmBuilder,
    input: &build::Inputs<'_>,
) -> Result<Option<MaterializedProjection>> {
    use crate::window::{SourceReadSet, SourceSegment, ValidSourceCover};
    let session = input.session;
    let Some(cached) = session.recovery.materialized.as_ref() else {
        return Ok(None);
    };
    if session.recovery.sources.len() != session.messages.len()
        || summaries_digest(session)? != cached.summaries_digest
        || cached.epoch != session.recovery.materialization_epoch
    {
        return Ok(None);
    }
    let mut segments = Vec::with_capacity(cached.entries.len() + 1);
    for entry in &cached.entries {
        if entry.projected.is_some() {
            continue;
        }
        let Some(message) = session.messages.get(entry.ordinal) else {
            return Err(RecoveryError::MissingSource.into());
        };
        let Some(source) = session.recovery.sources.get(entry.ordinal) else {
            return Err(RecoveryError::MissingSource.into());
        };
        segments.push(SourceSegment {
            start: entry.ordinal,
            messages: std::slice::from_ref(message),
            sources: std::slice::from_ref(source),
        });
    }
    if cached.source_count > session.messages.len() {
        return Ok(None);
    }
    if cached.source_count < session.messages.len() {
        segments.push(SourceSegment {
            start: cached.source_count,
            messages: &session.messages[cached.source_count..],
            sources: &session.recovery.sources[cached.source_count..],
        });
    }
    let covers = [ValidSourceCover {
        session: session.id,
        project: session.recovery.project.id.clone(),
        context_revision: session.context_revision,
        recovery_revision: session.recovery.revision,
        epoch: session.recovery.materialization_epoch,
        end: cached.source_count,
        source_digest: sources_digest(session, cached.source_count)?,
        visibility_digest: visibility_digest(session)?,
        summaries_digest: summaries_digest(session)?,
        view: None,
    }];
    let budget = ContextBuilder {
        limit: builder.limit,
        output_reserve: builder.output_reserve,
        margin: builder.margin,
    };
    let system = PromptInstructions::interactive("");
    let window_input = PrepareWindowInput {
        window: SourceWindow {
            session: session.id,
            project: &session.recovery.project.id,
            context_revision: session.context_revision,
            recovery_revision: session.recovery.revision,
            epoch: session.recovery.materialization_epoch,
            absolute_total: session.messages.len(),
            segments: &segments,
            summaries: &session.summaries,
            recovery: &session.recovery,
            materialization: Some(cached),
            valid_covers: &covers,
            read_set: SourceReadSet {
                view: None,
                entities: &[],
            },
        },
        builder: &budget,
        system: &system,
        live: input.live,
        tools: input.tools,
        model: input.model_name,
    };
    match replay(&window_input, input.model, input.system, input.live) {
        Ok(projection) => Ok(Some(projection)),
        Err(WindowFailure::RebuildRequired(_))
        | Err(WindowFailure::Context(Error::ContextBudgetExceeded)) => Ok(None),
        Err(WindowFailure::Context(error)) => Err(error),
        Err(WindowFailure::MissingSource(_)) => {
            Err(RecoveryError::MissingSource.into())
        }
        Err(_) => Err(RecoveryError::SourceChanged.into()),
    }
}

fn source<'a>(
    window: &SourceWindow<'a>,
    ordinal: usize,
) -> WindowResult<(&'a Message, &'a SourceEntry)> {
    let position = window.segments.partition_point(|s| s.start <= ordinal);
    let segment = position
        .checked_sub(1)
        .and_then(|index| window.segments.get(index))
        .ok_or(WindowFailure::MissingSource(ordinal))?;
    let offset = ordinal - segment.start;
    let message = segment
        .messages
        .get(offset)
        .ok_or(WindowFailure::MissingSource(ordinal))?;
    let entry = segment
        .sources
        .get(offset)
        .ok_or(WindowFailure::MissingSource(ordinal))?;
    Ok((message, entry))
}

fn validate_segments(window: &SourceWindow<'_>) -> WindowResult<()> {
    let mut end = 0;
    let mut previous_id = None;
    for segment in window.segments {
        let next = segment
            .start
            .checked_add(segment.messages.len())
            .ok_or(WindowFailure::InvalidSegment)?;
        if segment.start < end
            || next > window.absolute_total
            || segment.messages.len() != segment.sources.len()
        {
            return Err(WindowFailure::InvalidSegment);
        }
        for (offset, (message, entry)) in
            segment.messages.iter().zip(segment.sources).enumerate()
        {
            if entry.ordinal != segment.start + offset
                || entry.reference.session != window.session
                || entry.reference.project.id != window.project
                || entry.reference.part != crate::SourcePart::Message
                || entry.reference.digest
                    != super::super::digest(std::slice::from_ref(message))
                || previous_id.is_some_and(|id| entry.reference.message <= id)
            {
                return Err(WindowFailure::InvalidSegment);
            }
            previous_id = Some(entry.reference.message);
        }
        end = next;
    }
    Ok(())
}

fn cover_digest(
    window: &SourceWindow<'_>,
    cached: &ContextMaterialization,
) -> WindowResult<u64> {
    let cover = window
        .valid_covers
        .iter()
        .find(|cover| cover.end == cached.source_count)
        .ok_or(WindowFailure::InvalidCover)?;
    if cover.session != window.session
        || cover.project != window.project
        || cover.context_revision != window.context_revision
        || cover.recovery_revision != window.recovery_revision
        || cover.epoch != window.epoch
        || cover.view.as_ref() != window.read_set.view
        || cover.source_digest != cached.source_digest
        || cover.visibility_digest != cached.visibility_digest
        || cover.summaries_digest != cached.summaries_digest
    {
        return Err(WindowFailure::InvalidCover);
    }
    Ok(cover.source_digest)
}

fn validate_cache(
    input: &PrepareWindowInput<'_>,
    cached: &ContextMaterialization,
    system: &str,
) -> WindowResult<()> {
    use MaterializationReason::*;
    let window = &input.window;
    let reason = if cached.format_version != FORMAT_VERSION {
        Some(RendererChanged)
    } else if cached.system.role != "system"
        || fingerprint(&cached.system.content)? != cached.system_digest
    {
        Some(InvalidMaterialization)
    } else if cached.model != input.model {
        Some(ModelChanged)
    } else if cached.project != window.project {
        Some(ProjectChanged)
    } else if cached.system_digest != fingerprint(&system)? {
        Some(SystemChanged)
    } else if cached.tools_digest != tools_digest(input.tools)? {
        Some(ToolsChanged)
    } else if cached.budget != input.builder.budget()? {
        Some(BudgetChanged)
    } else if cached.source_count > window.absolute_total {
        Some(SourceChanged)
    } else if crate::materialization_expired(cached, crate::now_ms()) {
        Some(IdleExpired)
    } else {
        None
    };
    if let Some(reason) = reason {
        return Err(WindowFailure::RebuildRequired(reason));
    }
    if cached
        .entries
        .iter()
        .any(|e| e.ordinal >= cached.source_count)
        || cached
            .entries
            .windows(2)
            .any(|p| p[0].ordinal >= p[1].ordinal)
        || cached.epoch != window.epoch
        || window.recovery.revision != window.recovery_revision
        || window.recovery.project.id != window.project
    {
        return Err(WindowFailure::InvalidSegment);
    }
    Ok(())
}

pub(crate) fn materialize(
    input: &PrepareWindowInput<'_>,
    model: &dyn Model,
) -> WindowResult<MaterializedProjection> {
    replay(
        input,
        model,
        &input.system.assemble(),
        &input.system.render_runtime(input.live),
    )
}

fn replay(
    input: &PrepareWindowInput<'_>,
    model: &dyn Model,
    system: &str,
    live: &str,
) -> WindowResult<MaterializedProjection> {
    let window = &input.window;
    validate_segments(window)?;
    let cached = window
        .materialization
        .ok_or(WindowFailure::MissingSource(0))?;
    validate_cache(input, cached, system)?;
    let mut digest = cover_digest(window, cached)?;
    let hidden = window.recovery.hidden_messages();
    let expose = expose_sources(input.tools);
    let project = |ordinal| -> WindowResult<Message> {
        let (message, entry) = source(window, ordinal)?;
        Ok(crate::context::recovery::project_source(
            window.recovery,
            entry,
            message,
            expose,
            &hidden,
        ))
    };
    let mut history = Vec::with_capacity(cached.entries.len());
    for entry in &cached.entries {
        history.push(match &entry.projected {
            Some(message) => message.clone(),
            None => project(entry.ordinal)?,
        });
    }
    let mut materialization = cached.clone();
    let tail_count = window.absolute_total - cached.source_count;
    let loaded = window
        .segments
        .iter()
        .map(|s| s.messages.len())
        .sum::<usize>();
    if tail_count > loaded {
        return Err(WindowFailure::MissingSource(cached.source_count));
    }
    for ordinal in cached.source_count..window.absolute_total {
        let (_, entry) = source(window, ordinal)?;
        digest = (digest ^ entry.reference.digest ^ entry.reference.message)
            .wrapping_mul(0x100000001b3);
        history.push(project(ordinal)?);
        materialization.entries.push(FrozenProjectionEntry {
            ordinal,
            projected: None,
        });
    }
    super::super::interrupted_calls::closed_groups(&history)
        .map_err(|error| WindowFailure::Context(error.into()))?;
    let messages = build::assemble(&mut materialization, history, live)?;
    let tokens = count_tokens(&messages, input.tools, model)?;
    let budget = input.builder.budget()?;
    if tokens > budget {
        return Err(Error::ContextBudgetExceeded.into());
    }
    let growth = (cached.budget / 20).max(1024);
    if tokens > budget - budget.div_ceil(5)
        && tokens > cached.folded_tokens.saturating_add(growth)
    {
        return Err(WindowFailure::RebuildRequired(
            MaterializationReason::BudgetPressure,
        ));
    }
    materialization.reason = MaterializationReason::PrefixReplay;
    materialization.selection_digest =
        fingerprint(&window.recovery.tool_selection)?;
    materialization.source_count = window.absolute_total;
    materialization.source_digest = digest;
    materialization.last_used_ms = crate::now_ms();
    Ok(MaterializedProjection {
        messages,
        tokens,
        materialization,
    })
}
