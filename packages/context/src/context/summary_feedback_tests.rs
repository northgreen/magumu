//! 服务端输入拒绝的当轮恢复、原文身份与取消排空回归。
use super::compression_tests::{call, publish, result, session};
use super::*;
use crate::{LocalFuture, TokenInput};
use proptest::prelude::*;
use std::cell::{Cell, RefCell};

fn http(message: String) -> Error {
    Error::Host(Box::new(magumu_session_api::Error::ModelHttp {
        status: 400,
        code: None,
        message,
        retry_after_ms: None,
    }))
}

fn rejection(actual: usize, limit: usize) -> Error {
    http(format!(
        "number of input tokens ({actual}) has exceeded \
         max_prompt_tokens ({limit}) limit."
    ))
}

fn request_size(input: &TokenInput) -> usize {
    let TokenInput::Request { messages, .. } = input else {
        panic!("摘要应使用完整请求估计");
    };
    messages.iter().map(|message| message.content.len()).sum()
}

struct FeedbackModel {
    requests: RefCell<Vec<ModelRequest>>,
    estimates: RefCell<Vec<(bool, usize)>>,
    rejected: Cell<bool>,
    corrected: Cell<usize>,
    update: bool,
    reject_at: usize,
    failure: Error,
    service_limit: Option<usize>,
    emit_end: bool,
}
impl FeedbackModel {
    fn new(update: bool, reject_at: usize, failure: Error) -> Self {
        Self {
            requests: RefCell::new(Vec::new()),
            estimates: RefCell::new(Vec::new()),
            rejected: Cell::new(false),
            corrected: Cell::new(1),
            update,
            reject_at,
            failure,
            service_limit: None,
            emit_end: true,
        }
    }
}
impl Model for FeedbackModel {
    fn estimate(&self, input: TokenInput) -> LocalFuture<Result<usize>> {
        let tokens = request_size(&input) * self.corrected.get();
        self.estimates
            .borrow_mut()
            .push((self.rejected.get(), tokens));
        Box::pin(async move { Ok(tokens) })
    }

    fn generate(
        &self,
        request: ModelRequest,
        events: mpsc::Sender<ModelEvent>,
        _: CancellationToken,
    ) -> LocalFuture<Result<()>> {
        let attempt = self.requests.borrow().len();
        let actual = request
            .messages
            .iter()
            .map(|message| message.content.len())
            .sum::<usize>()
            * 2;
        self.requests.borrow_mut().push(request);
        if attempt == self.reject_at {
            self.rejected.set(true);
            if self.update {
                self.corrected.set(2);
            }
            let error = self.service_limit.map_or_else(
                || self.failure.clone(),
                |limit| rejection(actual, limit),
            );
            let emit_end = self.emit_end;
            return Box::pin(async move {
                // 失败流的部分输出也必须被丢弃。
                events
                    .send(ModelEvent::Text("discard-partial".into()))
                    .await
                    .unwrap();
                if emit_end {
                    events
                        .send(ModelEvent::End(Err(error.clone())))
                        .await
                        .unwrap();
                }
                Err(error)
            });
        }
        Box::pin(async move {
            events
                .send(ModelEvent::Text("verified summary".into()))
                .await
                .unwrap();
            events.send(ModelEvent::Finished).await.unwrap();
            Ok(())
        })
    }
}

fn feedback_builder() -> AlgorithmBuilder {
    AlgorithmBuilder {
        limit: 5000,
        output_reserve: 200,
        margin: 50,
    }
}

fn run<T>(future: impl std::future::Future<Output = T>) -> T {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    tokio::task::LocalSet::new().block_on(&runtime, future)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(12))]
    #[test]
    fn feedback_replans_pending_groups_and_publishes(
        size in 440usize..650,
        reject_at in 0usize..2,
        update in any::<bool>(),
        emit_end in any::<bool>(),
        tool_group in any::<bool>(),
    ) {
        run(async {
            let mut state = session((0..34).map(|_| {
                Message::text("assistant", "x".repeat(size))
            }).collect());
            if tool_group {
                state.messages[0] = call(438, &["fs", "interrupted"]);
                state.messages[1] = result(438, "fs");
            }
            synchronize(&mut state).unwrap();
            let original = serde_json::to_value(&state.messages).unwrap();
            let groups = source_groups(&state.messages, 0..30).unwrap();
            // 事故格式来自Run438；生成时补入该请求的真实计数。
            let mut probe = FeedbackModel::new(
                update, reject_at, rejection(9000, 3000),
            );
            probe.service_limit = Some(3000);
            probe.emit_end = emit_end;
            let probe = Rc::new(probe);
            let summary = feedback_builder().compress(
                &state, probe.clone(), CancellationToken::new(),
            ).await.unwrap().unwrap();
            assert_eq!((summary.start, summary.end), (0, 30));
            assert_eq!(summary.source_digest, digest(&state.messages[..30]));
            assert!(!summary.text.contains("discard-partial"));
            let requests = probe.requests.borrow();
            let failed = &requests[reject_at].messages[1].content;
            let retry = &requests[reject_at + 1].messages[1].content;
            assert!(retry.len() < failed.len());
            assert!(retry.matches("[message ").count()
                < failed.matches("[message ").count());
            // 只重估失败请求，updated mock明确证明读取新校准。
            let latest = probe.estimates.borrow().iter()
                .find(|(after, _)| *after).unwrap().1;
            let failed_size = failed.len() + SUMMARY_SYSTEM.len();
            assert_eq!(latest, failed_size * if update { 2 } else { 1 });
            let budget = if update { 2750 } else { 1375 };
            for request in &requests[reject_at + 1..] {
                let size = request.messages.iter()
                    .map(|message| message.content.len()).sum::<usize>();
                assert!(size * if update { 2 } else { 1 } <= budget);
                assert!(size * 2 <= 2750);
            }
            let successful = requests.iter().enumerate()
                .filter(|(index, _)| *index != reject_at)
                .map(|(_, request)| request.messages[1].content.as_str())
                .collect::<String>();
            assert_eq!(successful, groups.concat());
            drop(requests);
            publish(&mut state, &summary).unwrap();
            state.summaries.push(summary);
            assert!(feedback_builder().build(
                &state, "", "", &[], probe.as_ref(),
            ).unwrap().1 <= feedback_builder().budget().unwrap());
            assert_eq!(
                serde_json::to_value(&state.messages).unwrap(), original,
            );
        });
    }
}

#[test]
fn ordinary_http400_preserves_error_without_retry() {
    run(async {
        let error = http("invalid request parameter".into());
        let model = Rc::new(FeedbackModel::new(false, 0, error.clone()));
        let state = session(
            (0..12)
                .map(|_| Message::text("assistant", "evidence"))
                .collect(),
        );
        assert_eq!(
            feedback_builder()
                .compress(&state, model.clone(), CancellationToken::new(),)
                .await
                .unwrap_err(),
            error
        );
        assert_eq!(model.requests.borrow().len(), 1);
    });
}

#[test]
fn oversized_complete_tool_group_preserves_original_http() {
    run(async {
        let error = rejection(132689, 131072);
        let model = Rc::new(FeedbackModel::new(true, 0, error.clone()));
        let mut messages = vec![call(438, &["fs"]), result(438, "fs")];
        messages.extend((0..4).map(|_| Message::text("user", "tail")));
        let state = session(messages);
        assert_eq!(
            feedback_builder()
                .compress(&state, model.clone(), CancellationToken::new(),)
                .await
                .unwrap_err(),
            error
        );
        let requests = model.requests.borrow();
        assert_eq!(requests.len(), 1);
        assert!(requests[0].messages[1].content.contains("[message 0]"));
        assert!(requests[0].messages[1].content.contains("[message 1]"));
    });
}

#[test]
fn failure_after_success_returns_no_summary_candidate() {
    run(async {
        let error = http("invalid request parameter".into());
        let model = Rc::new(FeedbackModel::new(false, 1, error.clone()));
        let state = session(
            (0..34)
                .map(|_| Message::text("assistant", "x".repeat(600)))
                .collect(),
        );
        let original = serde_json::to_value(&state).unwrap();
        let failure = feedback_builder()
            .compress(&state, model.clone(), CancellationToken::new())
            .await
            .unwrap_err();
        assert_eq!(failure, error);
        assert_eq!(model.requests.borrow().len(), 2);
        assert_eq!(serde_json::to_value(&state).unwrap(), original);
    });
}

struct CancellingModel {
    started: Rc<tokio::sync::Notify>,
    drained: Rc<Cell<bool>>,
}
impl Model for CancellingModel {
    fn generate(
        &self,
        _: ModelRequest,
        events: mpsc::Sender<ModelEvent>,
        cancel: CancellationToken,
    ) -> LocalFuture<Result<()>> {
        let started = self.started.clone();
        let drained = self.drained.clone();
        Box::pin(async move {
            started.notify_one();
            cancel.cancelled().await;
            // 超过通道容量；消费者须持续排空才能等到任务清理完成。
            for _ in 0..64 {
                events
                    .send(ModelEvent::Text("discard".into()))
                    .await
                    .unwrap();
            }
            tokio::task::yield_now().await;
            drained.set(true);
            Err(Error::Cancelled)
        })
    }
}

#[test]
fn cancel_drains_generation_before_returning() {
    run(async {
        let started = Rc::new(tokio::sync::Notify::new());
        let drained = Rc::new(Cell::new(false));
        let model = Rc::new(CancellingModel {
            started: started.clone(),
            drained: drained.clone(),
        });
        let state = session(
            (0..12)
                .map(|_| Message::text("assistant", "evidence"))
                .collect(),
        );
        let cancel = CancellationToken::new();
        let trigger = cancel.clone();
        tokio::task::spawn_local(async move {
            started.notified().await;
            trigger.cancel();
        });
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(1),
            feedback_builder().compress(&state, model, cancel),
        )
        .await
        .expect("取消应及时排空");
        assert_eq!(result.unwrap_err(), Error::Cancelled);
        assert!(drained.get());
        assert!(state.summaries.is_empty());
    });
}
