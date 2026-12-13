//! 摘要逐片生成；输入超限与输出截断只调整尚未成功的原文组。
use super::*;
use magumu_model::input_feedback::InputTokenFeedback;
use std::ops::Range;
use tracing::Instrument;

pub(super) async fn summarize(
    builder: &AlgorithmBuilder,
    session: &Session,
    range: Range<usize>,
    model: Rc<dyn Model>,
    cancel: CancellationToken,
    limit: Option<usize>,
) -> Result<String> {
    let groups = source_ranges(&session.messages, range)?;
    let mut attempt = Attempt::new(
        builder,
        model,
        &cancel,
        compression_key(&session.recovery.project.id, session.id),
        limit,
    )?;
    let mut cursor = 0;
    let mut text = String::new();
    while cursor < groups.len() {
        let end = cursor.saturating_add(attempt.next_groups).min(groups.len());
        let (content, count) = select_ranges(
            &session.messages,
            &groups[cursor..end],
            attempt.budget,
            attempt.model.as_ref(),
            &cancel,
        )
        .await
        .map_err(|error| attempt.or_rejection(error))?;
        if let Some(part) = attempt.generate(&content, count).await? {
            text.push_str(&part);
            text.push('\n');
            cursor += count;
        }
    }
    Ok(text)
}

pub(super) fn compression_key(
    project: &str,
    session: crate::Id,
) -> Option<String> {
    crate::prompt_cache_scope(project, session, "compression")
}

/// 共享的摘要重试状态；来源选择器仅推进成功的完整组。
pub(super) struct Attempt<'a> {
    builder: &'a AlgorithmBuilder,
    pub(super) model: Rc<dyn Model>,
    cancel: &'a CancellationToken,
    cache_key: Option<String>,
    output_cap: usize,
    output_limit: usize,
    pub(super) budget: usize,
    group_limit: usize,
    pub(super) next_groups: usize,
    input_rejection: Option<InputRejection>,
    rejection: Option<Error>,
    replanned: Option<(InputTokenFeedback, usize)>,
}

impl<'a> Attempt<'a> {
    pub(super) fn new(
        builder: &'a AlgorithmBuilder,
        model: Rc<dyn Model>,
        cancel: &'a CancellationToken,
        cache_key: Option<String>,
        limit: Option<usize>,
    ) -> Result<Self> {
        let output_cap =
            builder.output_reserve.min(limit.unwrap_or(usize::MAX));
        Ok(Self {
            builder,
            model,
            cancel,
            cache_key,
            output_cap,
            output_limit: output_cap.min(4096),
            budget: builder.budget()?,
            group_limit: usize::MAX,
            next_groups: usize::MAX,
            input_rejection: None,
            rejection: None,
            replanned: None,
        })
    }

    pub(super) fn or_rejection(&self, error: Error) -> Error {
        if error == Error::ContextBudgetExceeded {
            return self.rejection.clone().unwrap_or(error);
        }
        error
    }

    pub(super) async fn estimate(&self, content: &str) -> Result<usize> {
        if self.cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let tokens = summary_input_tokens(self.model.as_ref(), content).await?;
        if self.cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        Ok(tokens)
    }

    pub(super) fn rejection(&self) -> Option<Error> {
        self.rejection.clone()
    }

    pub(super) async fn generate(
        &mut self,
        content: &str,
        count: usize,
    ) -> Result<Option<String>> {
        self.log_input_replan(count);
        let request = ModelRequest {
            audit: None,
            thinking: None,
            cache_key: self.cache_key.clone(),
            messages: vec![
                Message::text("system", SUMMARY_SYSTEM),
                Message::text("user", content),
            ],
            tools: vec![],
            output_limit: Some(self.output_limit),
        };
        match collect(self.model.clone(), request, self.cancel).await {
            Ok(part) => {
                self.next_groups = self.group_limit;
                Ok(Some(part))
            }
            Err(error) => {
                self.replan(content, count, error).await?;
                Ok(None)
            }
        }
    }

    async fn replan(
        &mut self,
        content: &str,
        count: usize,
        error: Error,
    ) -> Result<()> {
        if output_truncated(&error) {
            self.replan_output(count, &error)?;
        } else if let Some(feedback) =
            input_feedback(&error).filter(|_| count > 1)
        {
            // 生成可能已校准计数，缩放不得再次乘以旧的校准比例。
            let estimate =
                summary_input_tokens(self.model.as_ref(), content).await?;
            let learned = InputRejection { feedback, estimate };
            self.budget = learned.budget(self.builder, self.output_limit)?;
            self.input_rejection = Some(learned);
            // 每次服务端输入拒绝至少少试一组，计数取整时仍会终止。
            self.next_groups = count - 1;
            self.replanned = Some((feedback, count));
        } else {
            return Err(error);
        }
        self.rejection = Some(error);
        Ok(())
    }

    fn replan_output(&mut self, count: usize, error: &Error) -> Result<()> {
        let old_limit = self.output_limit;
        if self.output_limit < self.output_cap {
            self.output_limit =
                old_limit.saturating_mul(2).max(1).min(self.output_cap);
            if let Some(feedback) = &self.input_rejection {
                self.budget =
                    feedback.budget(self.builder, self.output_limit)?;
            }
        } else if count > 1 {
            self.group_limit = count.div_ceil(2);
            self.next_groups = self.group_limit;
        } else {
            return Err(error.clone());
        }
        tracing::debug!(
            event = "summary_output_replanned",
            previous_output_limit = old_limit,
            output_limit = self.output_limit,
            output_cap = self.output_cap,
            old_groups = count,
            new_groups_max = self.next_groups,
            input_budget = self.budget,
            "摘要输出截断，调整额度或缩小原文分片"
        );
        Ok(())
    }

    fn log_input_replan(&mut self, count: usize) {
        if let Some((feedback, old_groups)) = self.replanned.take() {
            tracing::debug!(
                event = "summary_input_replanned",
                actual = feedback.actual,
                limit = feedback.limit,
                old_groups,
                new_groups = count,
                input_budget = self.budget,
                "摘要输入按服务端反馈重新分片"
            );
        }
    }
}

/// 保留输入反馈的计数单位，增加输出额度时重新扣除服务端可用输入。
struct InputRejection {
    feedback: InputTokenFeedback,
    estimate: usize,
}
impl InputRejection {
    fn budget(
        &self,
        builder: &AlgorithmBuilder,
        output: usize,
    ) -> Result<usize> {
        let available = self
            .feedback
            .limit
            .saturating_sub(output)
            .saturating_sub(builder.margin)
            .min(builder.budget()?);
        Ok(scaled_budget(
            available,
            self.estimate,
            self.feedback.actual,
        ))
    }
}

fn output_truncated(error: &Error) -> bool {
    let reason = match error {
        Error::ModelIncomplete { reason } => reason,
        Error::Host(error) => {
            let magumu_session_api::Error::ModelIncomplete { reason } =
                error.as_ref()
            else {
                return false;
            };
            reason
        }
        _ => return false,
    };
    reason == "length：达到输出长度上限"
}

fn input_feedback(error: &Error) -> Option<InputTokenFeedback> {
    let Error::Host(error) = error else {
        return None;
    };
    let magumu_session_api::Error::ModelHttp {
        status, message, ..
    } = error.as_ref()
    else {
        // ProviderExhausted当前仅保留分类，没有明确HTTP正文可解析。
        return None;
    };
    InputTokenFeedback::from_http(*status, message)
}

fn scaled_budget(budget: usize, latest: usize, actual: usize) -> usize {
    let denominator = actual.max(latest).max(1) as u128;
    ((budget as u128 * latest as u128) / denominator) as usize
}

async fn select_ranges(
    messages: &[Message],
    groups: &[Range<usize>],
    budget: usize,
    model: &dyn Model,
    cancel: &CancellationToken,
) -> Result<(String, usize)> {
    let mut content = String::new();
    let mut count = 0;
    let mut ends = Vec::new();
    for group in groups {
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let rendered = render_source_group(messages, group.clone());
        let candidate = format!("{content}{rendered}");
        if summary_input_tokens(model, &candidate).await? > budget {
            break;
        }
        content = candidate;
        count += 1;
        ends.push(content.len());
    }
    // 异步计数期间其他请求可更新共享校准，最终分片须重新准入。
    while count > 0 {
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        if summary_input_tokens(model, &content).await? <= budget {
            return Ok((content, count));
        }
        count -= 1;
        content.truncate(count.checked_sub(1).map_or(0, |i| ends[i]));
    }
    Err(Error::ContextBudgetExceeded)
}

/// 成功终态与任务结果都确认后才交付正文；失败流的部分正文直接丢弃。
async fn collect(
    model: Rc<dyn Model>,
    request: ModelRequest,
    cancel: &CancellationToken,
) -> Result<String> {
    if cancel.is_cancelled() {
        return Err(Error::Cancelled);
    }
    let (tx, mut rx) = mpsc::channel(32);
    let generation_cancel = cancel.child_token();
    let task = tokio::task::spawn_local(
        model
            .generate(request, tx, generation_cancel.clone())
            .in_current_span(),
    );
    let mut guard = SummaryGuard {
        task,
        cancel: generation_cancel,
    };
    let mut part = String::new();
    let mut finished = false;
    let stream = loop {
        let event = tokio::select! {
            biased;
            _ = cancel.cancelled() => break Err(Error::Cancelled),
            event = rx.recv() => event,
        };
        let Some(event) = event else { break Ok(()) };
        match event {
            ModelEvent::Text(delta) => {
                if delta.len() > 65536 - part.len() {
                    break Err(Error::Protocol("summary too large".into()));
                }
                part.push_str(&delta);
            }
            ModelEvent::Call(_) => {
                break Err(Error::Protocol(
                    "summarizer attempted tool use".into(),
                ));
            }
            ModelEvent::Finished | ModelEvent::End(Ok(())) => finished = true,
            ModelEvent::End(Err(error)) => break Err(error),
        }
    };
    if stream.is_err() {
        guard.cancel.cancel();
    }
    // 取消后继续消费有界通道，释放发送者并等待受管生成清理完成。
    let result = drain(&mut guard, &mut rx, cancel).await;
    if cancel.is_cancelled() {
        return Err(Error::Cancelled);
    }
    stream?;
    result?;
    if !finished || part.trim().is_empty() {
        return Err(Error::Model("empty summary".into()));
    }
    Ok(part)
}

async fn drain(
    guard: &mut SummaryGuard,
    rx: &mut mpsc::Receiver<ModelEvent>,
    cancel: &CancellationToken,
) -> Result<()> {
    loop {
        tokio::select! {
            result = &mut guard.task => {
                return result.map_err(|error| Error::Model(error.to_string()))?;
            }
            _ = cancel.cancelled(), if !guard.cancel.is_cancelled() => {
                guard.cancel.cancel();
            }
            Some(_) = rx.recv() => {}
        }
    }
}

/// future被丢弃时保留停止生成语义；显式取消路径先等待排空。
struct SummaryGuard {
    task: tokio::task::JoinHandle<Result<()>>,
    cancel: CancellationToken,
}
impl Drop for SummaryGuard {
    fn drop(&mut self) {
        self.cancel.cancel();
        self.task.abort();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{LocalFuture, TokenInput};
    use std::cell::Cell;

    struct ChangingCalibration {
        calls: Cell<usize>,
    }

    impl Model for ChangingCalibration {
        fn estimate(&self, input: TokenInput) -> LocalFuture<Result<usize>> {
            let call = self.calls.get() + 1;
            self.calls.set(call);
            let TokenInput::Request { messages, .. } = input else {
                unreachable!();
            };
            let size = messages.iter().map(|m| m.content.len()).sum::<usize>();
            // 第三次查询模拟另一个请求发布了更高的真实计数。
            let tokens = size * if call >= 3 { 2 } else { 1 };
            Box::pin(async move { Ok(tokens) })
        }
    }

    #[tokio::test]
    async fn selected_chunk_rechecks_concurrent_calibration_change() {
        let messages = vec![Message::text("user", "a".repeat(1000)); 3];
        let groups = source_ranges(&messages, 0..messages.len()).unwrap();
        let model = ChangingCalibration {
            calls: Cell::new(0),
        };
        let (content, count) = select_ranges(
            &messages,
            &groups,
            2800,
            &model,
            &CancellationToken::new(),
        )
        .await
        .unwrap();
        assert_eq!(count, 1);
        assert_eq!(content, render_source_group(&messages, groups[0].clone()));
        assert!(summary_input_tokens(&model, &content).await.unwrap() <= 2800);
    }
}
