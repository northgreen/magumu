use super::super::interrupted_calls::PendingCalls;
use super::{ProjectionDegradation, project_assistant, project_tool, session};
use crate::window::SourceSegment;
use crate::{
    Error, FrozenFoldSource, HISTORY_SINCE_EMPTY, Id, Message, RecoveryError,
    RecoveryState, RecoveryStateExt, Result, SourcePart, Summary, ToolSpec,
    digest, json_fingerprint, runtime_context_message,
};
use std::collections::BTreeSet;

#[cfg(test)]
mod tests;

/// Scans contiguous source pages once for metadata used by every projection pass.
pub struct FrozenProjectionScan<'a> {
    plan: FrozenProjectionPlan<'a>,
    cursor: SourceCursor,
    fresh_tool_start: Option<usize>,
    pending: PendingCalls,
}

/// Frozen metadata for the dense-equivalent, uncovered request path.
/// Each pass reads the same ordered source view from the beginning.
pub struct FrozenProjectionPlan<'a> {
    session: Id,
    recovery: &'a RecoveryState,
    hidden: BTreeSet<u64>,
    expose_sources: bool,
    source: FrozenFoldSource<'a>,
    first_fresh_tool: usize,
    compartment: Option<Message>,
    interrupted_receipts: usize,
}

impl<'a> FrozenProjectionScan<'a> {
    /// Start scanning a complete source sequence from one authorized view.
    /// An active summary requires the summary-aware projection path.
    pub fn new(
        session: Id,
        recovery: &'a RecoveryState,
        summaries: &[Summary],
        source_count: usize,
        tools: &[ToolSpec],
    ) -> Result<Self> {
        if summaries.iter().any(|summary| summary.active) {
            return Err(Error::InvalidArguments(
                "未覆盖的分页投影要求不存在活动摘要".into(),
            ));
        }
        let hidden = recovery.hidden_messages();
        let source = FrozenFoldSource {
            project: &recovery.project.id,
            previous_epoch: recovery
                .materialized
                .as_ref()
                .map_or(recovery.materialization_epoch, |cached| cached.epoch),
            source_count,
            source_digest: 0,
            visibility_digest: json_fingerprint(&(
                &hidden,
                &recovery.deleted_sources,
                &recovery.restored,
            ))?,
            summaries_digest: json_fingerprint(&(
                summaries,
                &recovery.compartments,
            ))?,
            summaries_count: summaries.len(),
            compartments_count: recovery.compartments.len(),
            selection_digest: json_fingerprint(&recovery.tool_selection)?,
        };
        Ok(Self {
            plan: FrozenProjectionPlan {
                session,
                recovery,
                hidden,
                expose_sources: session::expose_sources(tools),
                source,
                first_fresh_tool: source_count,
                compartment: session::compartment_message(
                    recovery,
                    recovery.compartments.last(),
                ),
                interrupted_receipts: 0,
            },
            cursor: SourceCursor::default(),
            fresh_tool_start: None,
            pending: PendingCalls::default(),
        })
    }

    /// Consume one frozen page without retaining its messages or source entries.
    pub fn push_page(&mut self, page: SourceSegment<'_>) -> Result<()> {
        let cursor = self.cursor.advance(&self.plan, page)?;
        for (offset, message) in page.messages.iter().enumerate() {
            let ordinal = page.start + offset;
            if !message.calls.is_empty() {
                self.fresh_tool_start = Some(ordinal + 1);
            } else if message.role != "tool" {
                self.fresh_tool_start = None;
            }
            self.plan.first_fresh_tool = if message.role == "tool" {
                self.fresh_tool_start
                    .unwrap_or(self.plan.source.source_count)
            } else {
                self.plan.source.source_count
            };
            self.plan.interrupted_receipts +=
                self.pending.observe(message).len();
        }
        self.cursor = cursor;
        Ok(())
    }

    /// Check coverage and seal the metadata after the last page.
    pub fn finish(mut self) -> Result<FrozenProjectionPlan<'a>> {
        self.plan.source.source_digest = self.cursor.finish(&self.plan)?;
        self.plan.interrupted_receipts += self.pending.len();
        Ok(self.plan)
    }
}

impl<'a> FrozenProjectionPlan<'a> {
    /// Complete fold metadata, including the digest of the frozen source set.
    pub fn source(&self) -> &FrozenFoldSource<'a> {
        &self.source
    }

    /// Messages before the first source in the dense budget probe.
    pub fn probe_prefix(&self, system: &str, live: &str) -> Vec<Message> {
        let mut messages = vec![
            Message::text("system", system),
            runtime_context_message(live),
        ];
        messages.extend(self.compartment.clone());
        messages
    }

    /// Messages before the history in the folded request. M0 includes the
    /// derived interrupted receipt text, as in the dense fold.
    pub fn folded_prefix(&self, system: &str) -> Vec<Message> {
        let mut m0 = String::from("<session-history>\n");
        if let Some(compartment) = &self.compartment {
            m0.push_str(&compartment.content);
        }
        let receipt = super::super::interrupted_calls::interrupted_content();
        for index in 0..self.interrupted_receipts {
            if index > 0 || self.compartment.is_some() {
                m0.push_str("\n\n");
            }
            m0.push_str(&receipt);
        }
        m0.push_str("\n</session-history>");
        vec![
            Message::text("system", system),
            Message::text("user", m0),
            Message::text("user", HISTORY_SINCE_EMPTY),
        ]
    }

    /// Open a new pass at the first source, including for a rejected level.
    pub fn pass(
        &self,
        level: ProjectionDegradation,
    ) -> FrozenProjectionPass<'_, 'a> {
        FrozenProjectionPass {
            plan: self,
            level,
            cursor: SourceCursor::default(),
            pending: PendingCalls::default(),
        }
    }
}

/// One ordered pass over a plan's frozen pages at a single degradation level.
pub struct FrozenProjectionPass<'p, 'a> {
    plan: &'p FrozenProjectionPlan<'a>,
    level: ProjectionDegradation,
    cursor: SourceCursor,
    pending: PendingCalls,
}

/// A projected history message with the fold metadata needed by the caller.
#[derive(Debug, PartialEq)]
pub struct ProjectedHistoryMessage {
    /// Full request message, including tool and replay data.
    pub message: Message,
    /// Absolute source ordinal. Interrupted receipts are derived.
    pub ordinal: Option<usize>,
    /// Whether budget degradation changed the visibility-projected source.
    pub degraded: bool,
}

impl ProjectedHistoryMessage {
    fn receipt(message: Message) -> Self {
        Self {
            message,
            ordinal: None,
            degraded: false,
        }
    }
}

impl FrozenProjectionPass<'_, '_> {
    /// Project a full ordered source page. Callers can chunk the output again
    /// for transport, since synthetic receipts can expand the message count.
    pub fn push_page(
        &mut self,
        page: SourceSegment<'_>,
    ) -> Result<Vec<ProjectedHistoryMessage>> {
        let cursor = self.cursor.advance(self.plan, page)?;
        let mut output = Vec::with_capacity(page.messages.len());
        for (source, raw) in page.sources.iter().zip(page.messages) {
            let message = super::super::recovery::project_source(
                self.plan.recovery,
                source,
                raw,
                self.plan.expose_sources,
                &self.plan.hidden,
            );
            output.push(self.project_message(source.ordinal, message)?);
        }
        let mut paired = Vec::with_capacity(output.len());
        for message in output {
            self.pending.before(&message.message, |receipt| {
                paired.push(ProjectedHistoryMessage::receipt(receipt));
            });
            paired.push(message);
        }
        self.cursor = cursor;
        Ok(paired)
    }

    fn project_message(
        &self,
        ordinal: usize,
        mut message: Message,
    ) -> Result<ProjectedHistoryMessage> {
        let first_fresh = self.plan.first_fresh_tool;
        let level = self.level;
        let content = match message.role.as_str() {
            "tool" => {
                let (limits, steps): (&[usize], _) = if ordinal < first_fresh {
                    (&super::OLDER_TOOL_LIMITS, level.older_tools)
                } else {
                    (&super::FRESH_TOOL_LIMITS, level.fresh_tools)
                };
                steps
                    .checked_sub(1)
                    .map(|step| project_tool(&message, ordinal, limits[step]))
                    .transpose()?
            }
            "assistant" if ordinal < first_fresh.saturating_sub(1) => {
                level.older_assistants.checked_sub(1).and_then(|step| {
                    project_assistant(
                        &message,
                        ordinal,
                        super::OLDER_ASSISTANT_LIMITS[step],
                    )
                })
            }
            _ => None,
        };
        let degraded = content
            .as_ref()
            .is_some_and(|text| *text != message.content);
        if let Some(content) = content {
            message.content = content;
        }
        Ok(ProjectedHistoryMessage {
            message,
            ordinal: Some(ordinal),
            degraded,
        })
    }

    /// Check that this pass read the same complete source sequence, then emit
    /// any remaining derived receipts. For a folded request, append runtime
    /// after these receipts using [`crate::runtime_context_message`].
    pub fn finish(mut self) -> Result<Vec<ProjectedHistoryMessage>> {
        if self.cursor.finish(self.plan)? != self.plan.source.source_digest {
            return Err(RecoveryError::SourceChanged.into());
        }
        let mut output = Vec::new();
        self.pending.finish(|receipt| {
            output.push(ProjectedHistoryMessage::receipt(receipt))
        });
        Ok(output)
    }
}

#[derive(Clone, Copy)]
struct SourceCursor {
    next: usize,
    last_id: u64,
    digest: u64,
}

impl Default for SourceCursor {
    fn default() -> Self {
        Self {
            next: 0,
            last_id: 0,
            digest: 0xcbf29ce484222325,
        }
    }
}

impl SourceCursor {
    fn advance(
        mut self,
        plan: &FrozenProjectionPlan<'_>,
        page: SourceSegment<'_>,
    ) -> Result<Self> {
        if page.start != self.next
            || page.messages.is_empty()
            || page.sources.len() != page.messages.len()
            || page.messages.len() > plan.source.source_count - self.next
        {
            return Err(RecoveryError::MissingSource.into());
        }
        for (source, message) in page.sources.iter().zip(page.messages) {
            let reference = &source.reference;
            if source.ordinal != self.next
                || reference.session != plan.session
                || reference.project != plan.recovery.project
                || reference.part != SourcePart::Message
                || reference.message <= self.last_id
                || reference.digest != digest(std::slice::from_ref(message))
            {
                return Err(RecoveryError::SourceChanged.into());
            }
            self.next += 1;
            self.last_id = reference.message;
            self.digest = (self.digest ^ reference.digest ^ reference.message)
                .wrapping_mul(0x100000001b3);
        }
        Ok(self)
    }

    fn finish(self, plan: &FrozenProjectionPlan<'_>) -> Result<u64> {
        if self.next != plan.source.source_count {
            return Err(RecoveryError::MissingSource.into());
        }
        Ok(self.digest)
    }
}
