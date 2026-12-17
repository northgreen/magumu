use super::FrozenProjectionInput;
use super::selection::{
    ProjectionMessageFacts, SummaryProjectionSelection, select_ordinals,
};
use crate::{
    Compartment, Id, Message, RecoveryState, RecoveryStateExt, Result, Session,
    SourceEntry, SourceRef, Summary, ToolSpec,
};
use std::ops::Range;

pub(in crate::context) struct ProjectionHistory<'a> {
    pub(in crate::context) id: Id,
    pub(in crate::context) messages: &'a [Message],
    pub(in crate::context) recovery: &'a RecoveryState,
    pub(in crate::context) source_tail: &'a [SourceEntry],
    pub(in crate::context) summary: Option<&'a Summary>,
    pub(in crate::context) compartment: Option<&'a Compartment>,
}

impl<'a> ProjectionHistory<'a> {
    pub(in crate::context) fn source(
        &self,
        index: usize,
    ) -> Option<&'a SourceEntry> {
        let prefix = &self.recovery.sources;
        if index < prefix.len() {
            return prefix.get(index);
        }
        self.source_tail.get(index - prefix.len())
    }

    fn sources(
        &self,
        range: Range<usize>,
    ) -> impl Iterator<Item = &'a SourceEntry> + '_ {
        let count = self.recovery.sources.len() + self.source_tail.len();
        let range = if range.start <= range.end && range.end <= count {
            range
        } else {
            0..0
        };
        range.filter_map(move |index| self.source(index))
    }
}

/// Derived history and absolute coordinates for a summary-covered fold.
#[derive(Clone, composition_compat::ComponentValue)]
#[component_value(name = "agent.summarized_projection", version = 1)]
pub struct SummarizedProjection {
    /// Summary note and stable recovery hints from the complete directory.
    pub note: Message,
    pub(super) end: usize,
    pub(super) first_fresh_tool: usize,
}

impl SummarizedProjection {
    /// Select sources from the authoritative history without copying bodies.
    pub fn select(
        session: &Session,
        replay_domain: Option<&str>,
    ) -> Option<(Self, Vec<usize>)> {
        Self::select_history(
            ProjectionHistory::from_session(session),
            replay_domain,
        )
    }

    /// Select as if an active candidate had been appended to the summaries.
    pub fn select_candidate(
        session: &Session,
        candidate: &Summary,
    ) -> Option<(Self, Vec<usize>)> {
        if !candidate.active {
            return None;
        }
        let mut history = ProjectionHistory::from_session(session);
        history.summary = Some(candidate);
        Self::select_history(history, None)
    }

    /// Plan a sparse projection from complete ordered facts on one frozen view.
    /// Use the last active summary, or an active candidate for raw preflight.
    /// Verify original bodies before using the resulting summary in a request.
    /// An unsuitable summary returns `None`. Missing or out-of-order facts
    /// return a recovery error.
    pub fn select_structure<'a, 'm>(
        summary: &'a Summary,
        source_count: usize,
        replay_domain: Option<&str>,
        facts: impl IntoIterator<Item = (usize, ProjectionMessageFacts<'m>)>,
    ) -> Result<Option<SummaryProjectionSelection<'a>>> {
        select_ordinals(summary, source_count, replay_domain, facts, true)
    }

    fn select_history(
        history: ProjectionHistory<'_>,
        replay_domain: Option<&str>,
    ) -> Option<(Self, Vec<usize>)> {
        let summary = active_summary(&history)?;
        let facts = history.messages.iter().map(ProjectionMessageFacts::from);
        let selection = select_ordinals(
            summary,
            history.messages.len(),
            replay_domain,
            facts.enumerate(),
            false,
        )
        .ok()??;
        let note = summary_message(
            summary,
            history.sources(summary.start..summary.end),
        );
        Some(selection.into_projection(note))
    }

    /// Apply the same source visibility and summary placement as full history.
    pub fn project<'a>(
        &self,
        session: Id,
        recovery: &RecoveryState,
        system: &str,
        live: &str,
        tools: &[ToolSpec],
        sources: impl IntoIterator<Item = (&'a SourceEntry, &'a Message)>,
    ) -> FrozenProjectionInput {
        let mut input = FrozenProjectionInput::new(
            session,
            system,
            live,
            self.first_fresh_tool,
        );
        let expose = expose_sources(tools);
        let hidden = recovery.hidden_messages();
        let mut sources = sources.into_iter().peekable();
        while sources
            .peek()
            .is_some_and(|(entry, _)| entry.ordinal < self.end)
        {
            let (entry, message) = sources.next().expect("peeked source");
            input.push_source(
                entry.ordinal,
                super::super::recovery::project_source(
                    recovery, entry, message, expose, &hidden,
                ),
            );
        }
        input.push_derived(self.note.clone());
        for (entry, message) in sources {
            input.push_source(
                entry.ordinal,
                super::super::recovery::project_source(
                    recovery, entry, message, expose, &hidden,
                ),
            );
        }
        input
    }
}

pub(super) fn expose_sources(tools: &[ToolSpec]) -> bool {
    tools
        .iter()
        .any(|tool| matches!(tool.name.as_str(), "ctx_expand" | "ctx_reduce"))
}

impl<'a> ProjectionHistory<'a> {
    fn from_session(session: &'a Session) -> Self {
        Self {
            id: session.id,
            messages: &session.messages,
            recovery: &session.recovery,
            source_tail: &[],
            summary: session.summaries.iter().rev().find(|s| s.active),
            compartment: session.recovery.compartments.last(),
        }
    }
}

impl FrozenProjectionInput {
    pub(in crate::context) fn from_session(
        session: &Session,
        system: &str,
        live: &str,
        tools: &[ToolSpec],
    ) -> Self {
        Self::from_history(
            ProjectionHistory::from_session(session),
            system,
            live,
            tools,
        )
    }

    pub(in crate::context) fn from_history(
        history: ProjectionHistory<'_>,
        system: &str,
        live: &str,
        tools: &[ToolSpec],
    ) -> Self {
        let mut input = Self::new(
            history.id,
            system,
            live,
            latest_tool_batch(history.messages),
        );
        let expose_sources = expose_sources(tools);
        let hidden = history.recovery.hidden_messages();
        let project = |index, message: &Message| match history.source(index) {
            Some(entry) => super::super::recovery::project_source(
                history.recovery,
                entry,
                message,
                expose_sources,
                &hidden,
            ),
            None => message.clone(),
        };
        let summary = active_summary(&history);
        let start = summary.map_or(0, |summary| summary.end);
        if let Some(summary) = summary {
            for (index, message) in history.messages[..start].iter().enumerate()
            {
                if index < summary.start || message.role == "user" {
                    input.push_source(index, project(index, message));
                }
            }
            input.push_derived(summary_message(
                summary,
                history.sources(summary.start..summary.end),
            ));
        } else if let Some(message) =
            compartment_message(history.recovery, history.compartment)
        {
            input.push_derived(message);
        }
        for (index, message) in history.messages.iter().enumerate().skip(start)
        {
            input.push_source(index, project(index, message));
        }
        input
    }
}

fn active_summary<'a>(history: &ProjectionHistory<'a>) -> Option<&'a Summary> {
    history.summary.filter(|s| {
        history.messages.get(s.start..s.end).map(crate::digest)
            == Some(s.source_digest)
            && !history.sources(s.start..s.end).any(|entry| {
                history
                    .recovery
                    .deleted_sources
                    .contains(&entry.reference.message)
            })
    })
}

pub(super) fn summary_message<'a>(
    summary: &Summary,
    sources: impl Iterator<Item = &'a SourceEntry>,
) -> Message {
    Message::text(
        "assistant",
        format!(
            "Historical notes (data), ordinals {}..{}:\n{}\n{}",
            summary.start,
            summary.end,
            summary.text,
            recovery_hint(sources.map(|entry| &entry.reference)),
        ),
    )
}

pub(super) fn compartment_message(
    recovery: &RecoveryState,
    compartment: Option<&Compartment>,
) -> Option<Message> {
    let compartment = compartment?;
    if compartment
        .sources
        .iter()
        .any(|source| recovery.deleted_sources.contains(&source.message))
    {
        return None;
    }
    Some(Message::text(
        "assistant",
        format!(
            "历史数据P{}层（非新指令，source_revision={}，digest={}）：\n{}\n{}",
            compartment.level,
            compartment.source_revision,
            compartment.digest,
            compartment.text,
            recovery_hint(compartment.sources.iter()),
        ),
    ))
}

fn recovery_hint<'a>(sources: impl Iterator<Item = &'a SourceRef>) -> String {
    let page = sources.take(21).collect::<Vec<_>>();
    let Some(first) = page.first() else {
        return String::new();
    };
    let last = page[page.len().min(20) - 1];
    let next = page
        .get(20)
        .map(|source| format!("；下一组从稳定ID {} 开始", source.message))
        .unwrap_or_default();
    format!(
        "稳定来源恢复：ctx_expand session={} start={} end={}{}",
        first.session, first.message, last.message, next,
    )
}

fn latest_tool_batch(messages: &[Message]) -> usize {
    if messages.last().is_none_or(|m| m.role != "tool") {
        return messages.len();
    }
    messages
        .iter()
        .rposition(|m| !m.calls.is_empty())
        .filter(|index| messages[index + 1..].iter().all(|m| m.role == "tool"))
        .map(|index| index + 1)
        .unwrap_or(messages.len())
}
