use super::session::{SummarizedProjection, summary_message};
use crate::context::source_digest::MessageDigest;
use crate::{Id, Message, RecoveryError, RecoveryState, Result, Summary};
use std::collections::BTreeMap;

/// Borrowed message facts needed to select summary-covered ordinals.
#[derive(Clone, Copy, Debug)]
pub struct ProjectionMessageFacts<'a> {
    /// Persisted message role.
    pub role: &'a str,
    /// Domain of the original provider replay state, when present.
    pub replay_domain: Option<&'a str>,
    /// Whether the original message declares any calls.
    pub has_calls: bool,
    /// Run used to distinguish results with the same call ID.
    pub run: Option<Id>,
    /// Call ID carried by the result, when present.
    pub result_call_id: Option<&'a str>,
}

impl<'a> From<&'a Message> for ProjectionMessageFacts<'a> {
    fn from(message: &'a Message) -> Self {
        Self {
            role: &message.role,
            replay_domain: message.replay.as_ref().map(|r| r.domain.as_str()),
            has_calls: !message.calls.is_empty(),
            run: message.run,
            result_call_id: message.call_id.as_deref(),
        }
    }
}

/// Structural read plan for an active summary on one frozen view.
/// Verify the covered originals before constructing a summarized projection.
pub struct SummaryProjectionSelection<'a> {
    pub(super) summary: &'a Summary,
    pub(super) source_count: usize,
    pub(super) first_fresh_tool: usize,
    ordinals: Vec<usize>,
    ambiguous_tools: bool,
}

impl<'a> SummaryProjectionSelection<'a> {
    /// Absolute ordinals to load for the projected history, in request order.
    pub fn ordinals(&self) -> &[usize] {
        &self.ordinals
    }

    /// A selected tool result shares its `(run, call_id)` with another source.
    pub fn has_ambiguous_tool_annotations(&self) -> bool {
        self.ambiguous_tools
    }

    /// Start verifying original bodies using the directory from the same view.
    pub fn verify_originals(
        self,
        recovery: &'a RecoveryState,
    ) -> Result<SummaryProjectionVerification<'a>> {
        if recovery.sources.len() != self.source_count {
            return Err(RecoveryError::MissingSource.into());
        }
        let range = self.summary.start..self.summary.end;
        for (ordinal, entry) in range.clone().zip(&recovery.sources[range]) {
            if entry.ordinal != ordinal {
                return Err(RecoveryError::SourceChanged.into());
            }
            if recovery.deleted_sources.contains(&entry.reference.message) {
                return Err(RecoveryError::SourceDeleted.into());
            }
        }
        Ok(SummaryProjectionVerification {
            next: self.summary.start,
            selection: self,
            recovery,
            digest: MessageDigest::new(),
        })
    }
}

/// Incremental original-body verification for a structural read plan.
pub struct SummaryProjectionVerification<'a> {
    selection: SummaryProjectionSelection<'a>,
    recovery: &'a RecoveryState,
    next: usize,
    digest: MessageDigest,
}

impl SummaryProjectionVerification<'_> {
    /// Hash one contiguous page of original messages from the same frozen view.
    /// Pages must cover exactly the summary's range in ordinal order.
    pub fn push_page(
        &mut self,
        start: usize,
        originals: &[Message],
    ) -> Result<()> {
        if start != self.next
            || originals.is_empty()
            || originals.len() > self.selection.summary.end - self.next
        {
            return Err(RecoveryError::MissingSource.into());
        }
        self.digest.append(originals)?;
        self.next += originals.len();
        Ok(())
    }

    /// Release the usable projection and selected ordinals after digest validation.
    pub fn finish(self) -> Result<(SummarizedProjection, Vec<usize>)> {
        let summary = self.selection.summary;
        if self.next != summary.end {
            return Err(RecoveryError::MissingSource.into());
        }
        if self.digest.finish() != summary.source_digest {
            return Err(RecoveryError::SourceChanged.into());
        }
        let sources = &self.recovery.sources[summary.start..summary.end];
        let note = summary_message(summary, sources.iter());
        Ok(self.selection.into_projection(note))
    }
}

impl SummaryProjectionSelection<'_> {
    pub(super) fn into_projection(
        self,
        note: Message,
    ) -> (SummarizedProjection, Vec<usize>) {
        (
            SummarizedProjection {
                note,
                end: self.summary.end,
                first_fresh_tool: self.first_fresh_tool,
            },
            self.ordinals,
        )
    }
}

pub(super) fn select_ordinals<'s, 'm>(
    summary: &'s Summary,
    source_count: usize,
    replay_domain: Option<&str>,
    facts: impl IntoIterator<Item = (usize, ProjectionMessageFacts<'m>)>,
    check_ambiguity: bool,
) -> Result<Option<SummaryProjectionSelection<'s>>> {
    if !summary.active
        || summary.start >= summary.end
        || summary.end > source_count
    {
        return Ok(None);
    }
    let mut scan = OrdinalSelection::default();
    let mut facts = facts.into_iter();
    for ordinal in 0..source_count {
        let Some((actual, message)) = facts.next() else {
            return Err(RecoveryError::MissingSource.into());
        };
        if actual != ordinal {
            return Err(RecoveryError::SourceChanged.into());
        }
        scan.observe(summary, ordinal, message, replay_domain, check_ambiguity);
    }
    if facts.next().is_some() {
        return Err(RecoveryError::SourceChanged.into());
    }
    Ok(scan.finish(summary, source_count))
}

#[derive(Default)]
struct OrdinalSelection<'a> {
    ordinals: Vec<usize>,
    tools: BTreeMap<(Id, &'a str), ToolResultUse>,
    batch: FreshToolBatch,
    covered_non_user: bool,
    foreign_replay: bool,
}

impl<'a> OrdinalSelection<'a> {
    fn observe(
        &mut self,
        summary: &Summary,
        ordinal: usize,
        message: ProjectionMessageFacts<'a>,
        replay_domain: Option<&str>,
        check_ambiguity: bool,
    ) {
        let covered = (summary.start..summary.end).contains(&ordinal);
        let user = message.role == "user";
        let selected = !covered || user;
        if selected {
            self.ordinals.push(ordinal);
        }
        self.covered_non_user |= covered && !user;
        self.foreign_replay |= covered
            && replay_domain
                .zip(message.replay_domain)
                .is_some_and(|(requested, actual)| requested != actual);
        self.batch.observe(ordinal, message);
        if check_ambiguity
            && message.role == "tool"
            && let Some(key) = message.run.zip(message.result_call_id)
        {
            self.tools.entry(key).or_default().observe(selected);
        }
    }

    fn finish<'s>(
        self,
        summary: &'s Summary,
        source_count: usize,
    ) -> Option<SummaryProjectionSelection<'s>> {
        if !self.covered_non_user || self.foreign_replay {
            return None;
        }
        Some(SummaryProjectionSelection {
            summary,
            source_count,
            ordinals: self.ordinals,
            first_fresh_tool: self.batch.first_result(source_count),
            ambiguous_tools: self.tools.values().any(ToolResultUse::ambiguous),
        })
    }
}

#[derive(Default)]
struct ToolResultUse {
    seen: bool,
    selected: bool,
    repeated: bool,
}

impl ToolResultUse {
    fn observe(&mut self, selected: bool) {
        self.repeated |= self.seen;
        self.seen = true;
        self.selected |= selected;
    }

    fn ambiguous(&self) -> bool {
        self.repeated && self.selected
    }
}

#[derive(Default)]
struct FreshToolBatch {
    after_call: Option<usize>,
    first_result: Option<usize>,
}

impl FreshToolBatch {
    fn observe(&mut self, ordinal: usize, message: ProjectionMessageFacts<'_>) {
        let is_tool = message.role == "tool";
        if message.has_calls {
            self.after_call = Some(ordinal + 1);
        } else if !is_tool {
            self.after_call = None;
        }
        self.first_result = self.after_call.filter(|_| is_tool);
    }

    fn first_result(&self, source_count: usize) -> usize {
        self.first_result.unwrap_or(source_count)
    }
}
