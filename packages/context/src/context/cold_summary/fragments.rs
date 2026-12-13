//! 摘要正文的累计准入；溢出时合并既有摘要与新片段。
use super::{Attempt, FrozenSummaryInput, Result, SummaryLimitStage, exceeded};

pub(super) const MERGE_PROMPT: &str = concat!(
    "Consolidate the following historical notes in order. ",
    "Preserve source ordinals and verified evidence.\n\n"
);
const SEPARATOR: &str = "\n---\n";

pub(super) struct Fragments {
    text: String,
    header_bytes: usize,
    summary_bytes: usize,
    input_bytes: usize,
}

impl Fragments {
    pub(super) fn new(
        input: &FrozenSummaryInput<'_>,
        text: String,
    ) -> Result<Self> {
        let header_bytes = text.len();
        let fragments = Self {
            text,
            header_bytes,
            summary_bytes: input.limits.summary_bytes,
            input_bytes: input.limits.input_bytes,
        };
        fragments.check_part("", input.range.start)?;
        Ok(fragments)
    }

    pub(super) async fn append(
        &mut self,
        mut part: String,
        ordinal: usize,
        attempt: &mut Attempt<'_>,
    ) -> Result<()> {
        self.check_part(&part, ordinal)?;
        if part.len() >= self.summary_bytes - self.text.len() {
            let input = self.merge_input(&part, ordinal)?;
            part = merge(&input, ordinal, attempt).await?;
            self.check_part(&part, ordinal)?;
            self.text.truncate(self.header_bytes);
        }
        self.text.push_str(&part);
        self.text.push('\n');
        Ok(())
    }

    fn check_part(&self, part: &str, ordinal: usize) -> Result<()> {
        let actual = self
            .header_bytes
            .saturating_add(part.len())
            .saturating_add(1);
        if actual > self.summary_bytes {
            return Err(exceeded(
                SummaryLimitStage::SummaryBytes,
                ordinal,
                actual,
                self.summary_bytes,
            ));
        }
        Ok(())
    }

    fn merge_input(&self, part: &str, ordinal: usize) -> Result<String> {
        let previous = &self.text[self.header_bytes..];
        let actual = MERGE_PROMPT
            .len()
            .saturating_add(previous.len())
            .saturating_add(SEPARATOR.len())
            .saturating_add(part.len());
        if actual > self.input_bytes {
            return Err(exceeded(
                SummaryLimitStage::MergeInputBytes,
                ordinal,
                actual,
                self.input_bytes,
            ));
        }
        Ok(format!("{MERGE_PROMPT}{previous}{SEPARATOR}{part}"))
    }

    pub(super) fn finish(self) -> String {
        self.text
    }
}

async fn merge(
    text: &str,
    ordinal: usize,
    attempt: &mut Attempt<'_>,
) -> Result<String> {
    loop {
        let actual = attempt.estimate(text).await?;
        if actual > attempt.budget {
            return Err(attempt.rejection().unwrap_or_else(|| {
                exceeded(
                    SummaryLimitStage::MergeInputTokens,
                    ordinal,
                    actual,
                    attempt.budget,
                )
            }));
        }
        // 两段笔记构成一个合并输入；只允许通过调整输出额度恢复截断。
        if let Some(part) = attempt.generate(text, 1).await? {
            return Ok(part);
        }
    }
}
