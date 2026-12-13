//! 冷摘要流水线，按绝对序数读组并按成功的模型分片推进。
use super::interrupted_calls::{interrupts, validate_group};
use super::source_digest::MessageDigest;
use super::summary_execution::{Attempt, compression_key};
use super::{
    AlgorithmBuilder, render_group, summary_candidate, summary_header,
};
use crate::{
    ContextModel, Error, FrozenSummaryGroup, FrozenSummaryInput,
    FrozenSummarySource, Result, Summary, SummaryGroupEnd, SummaryGroupRequest,
    SummaryLimitStage,
};
use std::{collections::VecDeque, fmt, rc::Rc};
use tokio_util::sync::CancellationToken;

mod fragments;
#[cfg(test)]
mod tests;

pub(crate) async fn compress(
    input: FrozenSummaryInput<'_>,
    source: &dyn FrozenSummarySource,
    model: Rc<dyn ContextModel>,
    cancel: CancellationToken,
) -> Result<Option<Summary>> {
    check_cancel(&cancel)?;
    validate_range(&input)?;
    if input.range.is_empty() {
        return Ok(None);
    }
    let builder = AlgorithmBuilder::from(input.builder);
    let key = compression_key(input.project, input.session);
    let limit = input.output_limit;
    let mut leaf =
        Attempt::new(&builder, model.clone(), &cancel, key.clone(), limit)?;
    let mut merge = Attempt::new(&builder, model, &cancel, key, limit)?;
    let mut fragments =
        fragments::Fragments::new(&input, summary_header(&input.range))?;
    let mut groups = Groups::new(&input, source, &cancel);
    while groups.has_next() {
        let chunk = groups.select(&leaf).await?;
        if let Some(part) = leaf.generate(&chunk.text, chunk.count).await? {
            fragments.append(part, chunk.start, &mut merge).await?;
            groups.pending.drain(..chunk.count);
        }
    }
    check_cancel(&cancel)?;
    Ok(Some(summary_candidate(
        input.range,
        groups.digest.finish(),
        fragments.finish(),
    )))
}

fn validate_range(input: &FrozenSummaryInput<'_>) -> Result<()> {
    if input.range.start > input.range.end
        || input.range.end > input.absolute_total.saturating_sub(4)
    {
        return Err(Error::Recovery(crate::RecoveryError::InvalidSummary));
    }
    Ok(())
}

fn check_cancel(cancel: &CancellationToken) -> Result<()> {
    if cancel.is_cancelled() {
        return Err(Error::Cancelled);
    }
    Ok(())
}

fn exceeded(
    stage: SummaryLimitStage,
    ordinal: usize,
    actual: usize,
    limit: usize,
) -> Error {
    Error::SummaryLimit {
        stage,
        ordinal,
        actual,
        limit,
    }
}

struct Groups<'a> {
    source: &'a dyn FrozenSummarySource,
    cancel: &'a CancellationToken,
    request: SummaryGroupRequest,
    input_bytes: usize,
    interrupted: bool,
    digest: MessageDigest,
    // 未成功的请求片段与至多一个未能放入该片段的组。
    pending: VecDeque<RenderedGroup>,
}

struct RenderedGroup {
    start: usize,
    text: String,
}

struct Chunk {
    start: usize,
    text: String,
    count: usize,
}

impl<'a> Groups<'a> {
    fn new(
        input: &FrozenSummaryInput<'_>,
        source: &'a dyn FrozenSummarySource,
        cancel: &'a CancellationToken,
    ) -> Self {
        Self {
            source,
            cancel,
            request: SummaryGroupRequest {
                start: input.range.start,
                end: input.range.end,
                max_bytes: input.limits.read_bytes,
            },
            input_bytes: input.limits.input_bytes,
            interrupted: false,
            digest: MessageDigest::new(),
            pending: VecDeque::new(),
        }
    }

    fn has_next(&self) -> bool {
        !self.pending.is_empty() || self.request.start < self.request.end
    }

    async fn group(&mut self, index: usize) -> Result<Option<&RenderedGroup>> {
        if index == self.pending.len() && self.request.start < self.request.end
        {
            self.load().await?;
        }
        Ok(self.pending.get(index))
    }

    async fn load(&mut self) -> Result<()> {
        check_cancel(self.cancel)?;
        let result = self
            .source
            .read_group(self.request, self.cancel.clone())
            .await;
        check_cancel(self.cancel)?;
        let group = result?;
        let (end, interrupted) = self.validate(&group)?;
        let raw_bytes = self.digest.append(&group.messages)?;
        if raw_bytes > self.request.max_bytes {
            return Err(exceeded(
                SummaryLimitStage::ReadBytes,
                group.start,
                raw_bytes,
                self.request.max_bytes,
            ));
        }
        self.pending
            .push_back(RenderedGroup::new(group, self.input_bytes)?);
        self.interrupted = interrupted;
        self.request.start = end;
        Ok(())
    }

    fn validate(&self, group: &FrozenSummaryGroup) -> Result<(usize, bool)> {
        let end = group.start.saturating_add(group.messages.len());
        let interrupted = group.end == SummaryGroupEnd::Interrupted;
        if group.start != self.request.start
            || end > self.request.end
            || end - group.start != group.messages.len()
            || (self.interrupted
                && !group.messages.first().is_some_and(interrupts))
            || !validate_group(&group.messages, interrupted)
        {
            return Err(Error::Protocol(format!(
                "冻结摘要原文组无效（ordinal={}）",
                self.request.start,
            )));
        }
        Ok((end, interrupted))
    }

    async fn select(&mut self, attempt: &Attempt<'_>) -> Result<Chunk> {
        let start = self
            .pending
            .front()
            .map_or(self.request.start, |group| group.start);
        let limit = self.input_bytes;
        let mut text = String::new();
        let mut ends = Vec::new();
        let mut actual = 0;
        for index in 0..attempt.next_groups {
            let Some(group) = self.group(index).await? else {
                break;
            };
            if group.text.len() > limit - text.len() {
                break;
            }
            text.push_str(&group.text);
            actual = attempt.estimate(&text).await?;
            if actual > attempt.budget {
                break;
            }
            ends.push(text.len());
        }
        // 共享校准可能在逐组计数期间变化，发送前复核完整分片。
        while let Some(end) = ends.last() {
            text.truncate(*end);
            actual = attempt.estimate(&text).await?;
            if actual <= attempt.budget {
                return Ok(Chunk {
                    start,
                    text,
                    count: ends.len(),
                });
            }
            ends.pop();
        }
        Err(attempt.rejection().unwrap_or_else(|| {
            exceeded(
                SummaryLimitStage::GroupInputTokens,
                start,
                actual,
                attempt.budget,
            )
        }))
    }
}

impl RenderedGroup {
    fn new(group: FrozenSummaryGroup, limit: usize) -> Result<Self> {
        let mut output = RenderBuffer {
            text: String::new(),
            limit,
            bytes: 0,
        };
        render_group(group.messages, group.start, &mut output)
            .expect("RenderBuffer counts the entire group");
        if output.bytes > limit {
            return Err(exceeded(
                SummaryLimitStage::GroupInputBytes,
                group.start,
                output.bytes,
                limit,
            ));
        }
        Ok(Self {
            start: group.start,
            text: output.text,
        })
    }
}

struct RenderBuffer {
    text: String,
    limit: usize,
    bytes: usize,
}

impl fmt::Write for RenderBuffer {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        self.bytes = self.bytes.saturating_add(text.len());
        if self.bytes <= self.limit {
            self.text.push_str(text);
        }
        Ok(())
    }
}
