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
    let groups = source_groups(&session.messages, range)?;
    let output_cap = builder.output_reserve.min(limit.unwrap_or(usize::MAX));
    let mut output_limit = output_cap.min(4096);
    let mut budget = builder.budget()?;
    let mut input_rejection: Option<InputRejection> = None;
    let mut cursor = 0;
    let mut ceiling = groups.len();
    let mut group_limit = groups.len();
    let mut rejection = None;
    let mut replanned: Option<(InputTokenFeedback, usize)> = None;
    let mut text = String::new();
    while cursor < groups.len() {
        let selected = select_chunk(
            &groups[cursor..ceiling],
            budget,
            model.as_ref(),
            &cancel,
        )
        .await;
        let (content, count) = match selected {
            Ok(chunk) => chunk,
            Err(Error::ContextBudgetExceeded) => {
                return Err(rejection.unwrap_or(Error::ContextBudgetExceeded));
            }
            Err(error) => return Err(error),
        };
        if let Some((feedback, old_groups)) = replanned.take() {
            tracing::debug!(
                event = "summary_input_replanned",
                actual = feedback.actual,
                limit = feedback.limit,
                old_groups,
                new_groups = count,
                input_budget = budget,
                "摘要输入按服务端反馈重新分片"
            );
        }
        let request = ModelRequest {
            audit: None,
            thinking: None,
            cache_key: crate::prompt_cache_scope(
                &session.recovery.project.id,
                session.id,
                "compression",
            ),
            messages: vec![
                Message::text("system", SUMMARY_SYSTEM),
                Message::text("user", &content),
            ],
            tools: vec![],
            output_limit: Some(output_limit),
        };
        match collect(model.clone(), request, &cancel).await {
            Ok(part) => {
                text.push_str(&part);
                text.push('\n');
                cursor += count;
                ceiling = cursor.saturating_add(group_limit).min(groups.len());
                // 保留最近的原始拒绝，后续单组无法装入时仍可诊断。
            }
            Err(error) => {
                if output_truncated(&error) {
                    let old_limit = output_limit;
                    if output_limit < output_cap {
                        output_limit = output_limit
                            .saturating_mul(2)
                            .max(1)
                            .min(output_cap);
                        if let Some(feedback) = &input_rejection {
                            budget = feedback.budget(builder, output_limit)?;
                        }
                    } else if count > 1 {
                        group_limit = count.div_ceil(2);
                        ceiling = cursor + group_limit;
                    } else {
                        return Err(error);
                    }
                    tracing::debug!(
                        event = "summary_output_replanned",
                        previous_output_limit = old_limit,
                        output_limit,
                        output_cap,
                        old_groups = count,
                        new_groups_max = ceiling - cursor,
                        input_budget = budget,
                        "摘要输出截断，调整额度或缩小原文分片"
                    );
                    rejection = Some(error);
                    continue;
                }
                let Some(feedback) = input_feedback(&error) else {
                    return Err(error);
                };
                if count == 1 {
                    return Err(error);
                }
                // generate已更新生产校准；mock仍可用actual/latest直接收紧。
                // latest已校准时比例至多为1，避免再次乘旧校准系数。
                let latest =
                    summary_input_tokens(model.as_ref(), &content).await?;
                let learned = InputRejection {
                    feedback,
                    estimate: latest,
                };
                budget = learned.budget(builder, output_limit)?;
                input_rejection = Some(learned);
                // 每次网络重试严格减少原文组，即使计数取整也能终止。
                ceiling = cursor + count - 1;
                replanned = Some((feedback, count));
                rejection = Some(error);
            }
        }
    }
    Ok(text)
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

async fn select_chunk(
    groups: &[String],
    budget: usize,
    model: &dyn Model,
    cancel: &CancellationToken,
) -> Result<(String, usize)> {
    let mut content = String::new();
    let mut count = 0;
    for group in groups {
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let candidate = format!("{content}{group}");
        if summary_input_tokens(model, &candidate).await? > budget {
            break;
        }
        content = candidate;
        count += 1;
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
        content.truncate(groups[..count].iter().map(String::len).sum());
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
                part.push_str(&delta);
                if part.len() > 65536 {
                    break Err(Error::Protocol("summary too large".into()));
                }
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
        let groups = vec!["a".repeat(1000); 3];
        let model = ChangingCalibration {
            calls: Cell::new(0),
        };
        let (content, count) =
            select_chunk(&groups, 2800, &model, &CancellationToken::new())
                .await
                .unwrap();
        assert_eq!(count, 1);
        assert_eq!(content, groups[0]);
        assert!(summary_input_tokens(&model, &content).await.unwrap() <= 2800);
    }
}
