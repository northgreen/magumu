use super::{archive, historian};
use crate::context::projection::ProjectionHistory;
use crate::*;

/// Staged automatic-summary metadata. Original bodies and cached projections
/// stay in the session. Prepare and apply within one host transaction.
pub struct SummaryPublication {
    tail: archive::Tail,
    compartment: historian::CompartmentPublication,
    summary: Summary,
    session: Id,
    revision: u64,
    generation: u64,
}

impl SummaryPublication {
    /// Validate and stage stable sources and the recovery compartment.
    pub fn stage(session: &Session, summary: Summary) -> RecoveryResult<Self> {
        let tail = archive::stage_sources(
            &session.recovery,
            session.id,
            &session.messages,
        )?;
        let compartment = stage_summary(session, &tail.entries, &summary)?;
        Ok(Self {
            tail,
            compartment,
            summary,
            session: session.id,
            revision: session.context_revision,
            generation: session.recovery.historian_generation,
        })
    }

    /// Project the staged result without copying the original history.
    pub fn project(
        &self,
        session: &Session,
        system: &PromptInstructions,
        live: &str,
        tools: &[ToolSpec],
    ) -> RecoveryResult<FrozenProjectionInput> {
        self.check_base(session)?;
        let summary = if self.summary.active {
            Some(&self.summary)
        } else {
            session
                .summaries
                .iter()
                .rev()
                .find(|summary| summary.active)
        };
        let history = ProjectionHistory {
            id: session.id,
            messages: &session.messages,
            recovery: &session.recovery,
            source_tail: &self.tail.entries,
            summary,
            compartment: Some(&self.compartment.compartment),
        };
        Ok(FrozenProjectionInput::from_history(
            history,
            &system.assemble(),
            live,
            tools,
        ))
    }

    /// Apply the validated recovery delta and append the summary in place.
    /// The host owns context revision advancement and durable confirmation.
    pub fn apply(self, session: &mut Session) -> RecoveryResult<()> {
        self.check_base(session)?;
        self.tail.apply(&mut session.recovery);
        self.compartment.apply(&mut session.recovery);
        session.summaries.push(self.summary);
        Ok(())
    }

    fn check_base(&self, session: &Session) -> RecoveryResult<()> {
        if session.id != self.session
            || session.context_revision != self.revision
        {
            return Err(RecoveryError::SourceChanged);
        }
        if session.recovery.historian_generation != self.generation {
            return Err(RecoveryError::InvalidLease);
        }
        Ok(())
    }
}

fn stage_summary(
    session: &Session,
    tail: &[SourceEntry],
    summary: &Summary,
) -> RecoveryResult<historian::CompartmentPublication> {
    let state = &session.recovery;
    session
        .messages
        .get(summary.start..summary.end)
        .ok_or(RecoveryError::InvalidSummary)?;
    let sources = state
        .sources
        .iter()
        .chain(tail)
        .skip(summary.start)
        .take(summary.end - summary.start)
        .map(|entry| entry.reference.clone())
        .collect();
    let candidate = Compartment {
        level: 1,
        sources,
        source_revision: session.context_revision,
        digest: summary.source_digest,
        text: summary.text.clone(),
        generator: summary.generator.clone(),
        budget: 65536,
        generation: state.historian_generation,
    };
    historian::stage_compartment(
        state,
        &session.messages,
        session.context_revision,
        state.historian_generation,
        candidate,
        |source| {
            archive::locate_entry(state, source, &session.messages, || {
                find_source(&state.sources, source.message)
                    .or_else(|| find_source(tail, source.message))
            })
        },
    )
}

fn find_source(entries: &[SourceEntry], id: u64) -> Option<&SourceEntry> {
    entries
        .binary_search_by_key(&id, |entry| entry.reference.message)
        .ok()
        .and_then(|index| entries.get(index))
}
