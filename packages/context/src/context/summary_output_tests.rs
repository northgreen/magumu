//! 摘要输出截断恢复：额度、完整原文组、来源身份和取消排空。
use super::compression_tests::{call, publish, result, session};
use super::*;
use crate::{LocalFuture, TokenInput};
use proptest::prelude::*;
use std::cell::{Cell, RefCell};
use std::time::Duration;

const LENGTH_REASON: &str = "length：达到输出长度上限";
const PARTIAL: &str = "discard partial";

fn incomplete(reason: &str, host: bool) -> Error {
    if host {
        return Error::Host(Box::new(
            magumu_session_api::Error::ModelIncomplete {
                reason: reason.into(),
            },
        ));
    }
    Error::ModelIncomplete {
        reason: reason.into(),
    }
}

fn input_rejection(actual: usize, limit: usize) -> Error {
    Error::Host(Box::new(magumu_session_api::Error::ModelHttp {
        status: 400,
        code: Some("context_length_exceeded".into()),
        message: format!(
            "number of input tokens ({actual}) has exceeded \
             max_prompt_tokens ({limit}) limit."
        ),
        retry_after_ms: None,
    }))
}

fn run<T>(future: impl std::future::Future<Output = T>) -> T {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    tokio::task::LocalSet::new().block_on(&runtime, async {
        tokio::time::timeout(Duration::from_secs(5), future)
            .await
            .expect("摘要重试或取消排空超时")
    })
}

fn builder(output_reserve: usize) -> AlgorithmBuilder {
    AlgorithmBuilder {
        limit: 131072,
        output_reserve,
        margin: 64,
    }
}

fn history(groups: usize, size: usize, tool_group: bool) -> Session {
    let mut messages = Vec::new();
    if tool_group {
        messages.push(call(448, &["done", "interrupted"]));
        messages.push(result(448, "done"));
    }
    messages.extend((usize::from(tool_group)..groups).map(|ordinal| {
        Message::text(
            "assistant",
            format!("evidence-{ordinal}: {}", "x".repeat(size)),
        )
    }));
    messages.extend((0..4).map(|_| Message::text("user", "保留的最新消息")));
    let mut state = session(messages);
    synchronize(&mut state).unwrap();
    state
}

fn groups(state: &Session) -> Vec<String> {
    source_groups(&state.messages, 0..state.messages.len() - 4).unwrap()
}

fn input_size(request: &ModelRequest) -> usize {
    request
        .messages
        .iter()
        .map(|message| message.content.len())
        .sum()
}

/// 将模型输入逐组消费；工具调用及其回执必须同时出现在请求中。
fn selected_groups(request: &ModelRequest, sources: &[String]) -> Vec<usize> {
    let mut remaining = request.messages[1].content.as_str();
    let mut selected = Vec::new();
    while !remaining.is_empty() {
        let (index, group) = sources
            .iter()
            .enumerate()
            .find(|(_, group)| remaining.starts_with(group.as_str()))
            .expect("摘要请求切开了完整原文组或改写了来源 ordinal");
        selected.push(index);
        remaining = &remaining[group.len()..];
    }
    assert!(!selected.is_empty(), "摘要请求应至少包含一个完整原文组");
    assert!(selected.windows(2).all(|pair| pair[0] + 1 == pair[1]));
    selected
}

struct Attempt {
    request: ModelRequest,
    error: Option<Error>,
}

type FailureRule = dyn Fn(usize, &ModelRequest) -> Option<Error>;

struct OutputModel {
    attempts: RefCell<Vec<Attempt>>,
    calibration: Rc<Cell<usize>>,
    failure: Box<FailureRule>,
}

impl OutputModel {
    fn new(
        failure: impl Fn(usize, &ModelRequest) -> Option<Error> + 'static,
    ) -> Self {
        Self {
            attempts: RefCell::new(Vec::new()),
            calibration: Rc::new(Cell::new(1)),
            failure: Box::new(failure),
        }
    }

    fn limits(&self) -> Vec<usize> {
        self.attempts
            .borrow()
            .iter()
            .map(|attempt| attempt.request.output_limit.unwrap())
            .collect()
    }
}

impl Model for OutputModel {
    fn estimate(&self, input: TokenInput) -> LocalFuture<Result<usize>> {
        let TokenInput::Request { messages, .. } = input else {
            panic!("摘要必须按完整请求估计输入");
        };
        let tokens = messages
            .iter()
            .map(|message| message.content.len())
            .sum::<usize>()
            * self.calibration.get();
        Box::pin(async move { Ok(tokens) })
    }

    fn generate(
        &self,
        request: ModelRequest,
        events: mpsc::Sender<ModelEvent>,
        _: CancellationToken,
    ) -> LocalFuture<Result<()>> {
        let index = self.attempts.borrow().len();
        assert!(index < 128, "摘要反复重试相同失败分片");
        let error = (self.failure)(index, &request);
        let content = request.messages[1].content.clone();
        self.attempts.borrow_mut().push(Attempt {
            request,
            error: error.clone(),
        });
        Box::pin(async move {
            if let Some(error) = error {
                events.send(ModelEvent::Text(PARTIAL.into())).await.unwrap();
                events
                    .send(ModelEvent::End(Err(error.clone())))
                    .await
                    .unwrap();
                return Err(error);
            }
            events.send(ModelEvent::Text(content)).await.unwrap();
            events.send(ModelEvent::Finished).await.unwrap();
            Ok(())
        })
    }
}

fn assert_coverage(state: &Session, summary: &Summary, model: &OutputModel) {
    assert_eq!((summary.start, summary.end), (0, state.messages.len() - 4));
    assert_eq!(
        summary.source_digest,
        digest(&state.messages[..summary.end])
    );
    let sources = groups(state);
    let mut cursor = 0;
    let mut successful_text = String::new();
    for attempt in model.attempts.borrow().iter() {
        let selected = selected_groups(&attempt.request, &sources);
        assert_eq!(selected[0], cursor, "已完成的原文组被重新生成");
        if attempt.error.is_none() {
            cursor += selected.len();
            successful_text.push_str(&attempt.request.messages[1].content);
            successful_text.push('\n');
        }
    }
    assert_eq!(cursor, sources.len(), "成功分片必须覆盖全部原文组");
    assert_eq!(summary.text.split_once('\n').unwrap().1, successful_text);
    assert!(!summary.text.contains(PARTIAL));
}

fn assert_publication(state: &mut Session, summary: &Summary) {
    let original = serde_json::to_value(&state.messages).unwrap();
    let sources = serde_json::to_value(&state.recovery.sources).unwrap();
    let original_digest = digest(&state.messages);
    publish(state, summary).unwrap();
    let published = state.recovery.compartments.last().unwrap();
    assert_eq!(published.text, summary.text);
    assert_eq!(published.digest, summary.source_digest);
    assert_eq!(serde_json::to_value(&state.messages).unwrap(), original);
    assert_eq!(
        serde_json::to_value(&state.recovery.sources).unwrap(),
        sources
    );
    assert_eq!(digest(&state.messages), original_digest);
}

fn assert_growth(limits: &[usize], cap: usize) {
    assert_eq!(limits[0], cap.min(4096));
    assert_eq!(limits.last(), Some(&cap));
    for pair in limits.windows(2) {
        assert!(pair[0] < pair[1]);
        assert_eq!(pair[1], (pair[0] * 2).min(cap));
    }
    assert!(limits.iter().all(|limit| *limit <= cap));
}

#[test]
fn run448_length_grows_4096_8192_16384_and_publishes_original_sources() {
    run(async {
        // Run448（2026-12-12）：4096额度后返回此规范length原因。
        let mut state = history(12, 160, true);
        let model = Rc::new(OutputModel::new(|_, request| {
            (request.output_limit.unwrap() < 16384)
                .then(|| incomplete(LENGTH_REASON, true))
        }));
        let summary = builder(16384)
            .compress(&state, model.clone(), CancellationToken::new())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(model.limits(), [4096, 8192, 16384]);
        let sources = groups(&state).concat();
        for attempt in model.attempts.borrow().iter() {
            assert_eq!(attempt.request.messages[1].content, sources);
        }
        assert_eq!(
            summary.text.matches("[derived interrupted result]").count(),
            1
        );
        assert!(summary.text.contains("[message 0] assistant"));
        assert!(summary.text.contains("[message 1] tool"));
        assert!(summary.text.contains("Run: Some(448)"));
        assert_coverage(&state, &summary, &model);
        assert_publication(&mut state, &summary);
    });
}

#[test]
fn explicit_6000_cap_never_overshoots() {
    run(async {
        let mut state = history(8, 120, false);
        let model = Rc::new(OutputModel::new(|_, request| {
            (request.output_limit.unwrap() < 6000)
                .then(|| incomplete(LENGTH_REASON, false))
        }));
        let summary = builder(16384)
            .compress_with_limit(
                &state,
                model.clone(),
                CancellationToken::new(),
                Some(6000),
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(model.limits(), [4096, 6000]);
        assert_coverage(&state, &summary, &model);
        assert_publication(&mut state, &summary);
    });
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(12))]

    #[test]
    fn output_growth_obeys_reserve_and_explicit_limit(
        reserve in 4097usize..20001,
        explicit in 4097usize..20001,
        count in 2usize..18,
        host in any::<bool>(),
    ) {
        run(async {
            let cap = reserve.min(explicit);
            let mut state = history(count, 96, false);
            let model = Rc::new(OutputModel::new(move |_, request| {
                (request.output_limit.unwrap() < cap)
                    .then(|| incomplete(LENGTH_REASON, host))
            }));
            let summary = builder(reserve).compress_with_limit(
                &state, model.clone(), CancellationToken::new(), Some(explicit),
            ).await.unwrap().unwrap();
            assert_growth(&model.limits(), cap);
            assert_coverage(&state, &summary, &model);
            assert_publication(&mut state, &summary);
        });
    }

    #[test]
    fn small_output_reserve_keeps_existing_initial_allowance(
        reserve in 1usize..4096,
        explicit in prop::option::of(1usize..8193),
        count in 1usize..12,
    ) {
        run(async {
            let state = history(count, 64, false);
            let model = Rc::new(OutputModel::new(|_, _| None));
            let summary = builder(reserve).compress_with_limit(
                &state, model.clone(), CancellationToken::new(), explicit,
            ).await.unwrap().unwrap();
            assert_eq!(model.limits(),
                [reserve.min(explicit.unwrap_or(usize::MAX))]);
            assert_coverage(&state, &summary, &model);
        });
    }

    #[test]
    fn output_cap_halves_complete_groups_and_remembers_ceiling(
        count in 9usize..26,
        accepted_groups in 2usize..5,
        cap in prop_oneof![Just(4096usize), 1usize..4096],
        host in any::<bool>(),
        tool_group in any::<bool>(),
    ) {
        run(async {
            let mut state = history(count, 96, tool_group);
            let sources = groups(&state);
            let rules = sources.clone();
            let model = Rc::new(OutputModel::new(move |_, request| {
                (selected_groups(request, &rules).len() > accepted_groups)
                    .then(|| incomplete(LENGTH_REASON, host))
            }));
            let summary = builder(cap).compress(
                &state, model.clone(), CancellationToken::new(),
            ).await.unwrap().unwrap();
            let attempts = model.attempts.borrow();
            assert!(attempts[0].error.is_some());
            let first_success = attempts.iter()
                .position(|attempt| attempt.error.is_none()).unwrap();
            for pair in attempts[..=first_success].windows(2) {
                let old = selected_groups(&pair[0].request, &sources);
                let new = selected_groups(&pair[1].request, &sources);
                assert_eq!(new.len(), old.len().div_ceil(2));
                assert_eq!(new[0], old[0]);
            }
            let ceiling = selected_groups(
                &attempts[first_success].request, &sources,
            ).len();
            for attempt in &attempts[first_success..] {
                assert!(attempt.error.is_none());
                assert!(selected_groups(&attempt.request, &sources).len()
                    <= ceiling);
            }
            assert!(attempts.iter().all(|attempt|
                attempt.request.output_limit == Some(cap)));
            drop(attempts);
            assert_coverage(&state, &summary, &model);
            assert_publication(&mut state, &summary);
        });
    }

    #[test]
    fn single_complete_group_exhausts_cap_with_original_error(
        reserve in 1usize..20001,
        explicit in 1usize..20001,
        host in any::<bool>(),
        tool_group in any::<bool>(),
    ) {
        run(async {
            let state = history(1, 96, tool_group);
            let original = serde_json::to_value(&state).unwrap();
            let error = incomplete(LENGTH_REASON, host);
            let failure = error.clone();
            let model = Rc::new(OutputModel::new(move |_, _| {
                Some(failure.clone())
            }));
            let actual = builder(reserve).compress_with_limit(
                &state, model.clone(), CancellationToken::new(), Some(explicit),
            ).await.unwrap_err();
            assert_eq!(actual, error);
            assert_growth(&model.limits(), reserve.min(explicit));
            assert!(model.attempts.borrow().len() <= 4);
            let source = groups(&state).concat();
            assert!(model.attempts.borrow().iter().all(|attempt|
                attempt.request.messages[1].content == source));
            assert_eq!(serde_json::to_value(&state).unwrap(), original);
        });
    }
}

#[test]
fn input_feedback_then_length_recomputes_budget_for_larger_output() {
    run(async {
        let mut state = history(16, 800, false);
        let calibration = Rc::new(Cell::new(1));
        let updated = calibration.clone();
        let mut model = OutputModel::new(move |index, request| {
            if index == 0 {
                updated.set(2);
                return Some(input_rejection(input_size(request) * 2, 20000));
            }
            (request.output_limit.unwrap() < 16384)
                .then(|| incomplete(LENGTH_REASON, true))
        });
        model.calibration = calibration;
        let model = Rc::new(model);
        let summary = builder(16384)
            .compress(&state, model.clone(), CancellationToken::new())
            .await
            .unwrap()
            .unwrap();
        for attempt in model.attempts.borrow().iter().skip(1) {
            let input = input_size(&attempt.request) * 2;
            let output = attempt.request.output_limit.unwrap();
            assert!(input + output + 64 <= 20000);
        }
        assert_coverage(&state, &summary, &model);
        assert_publication(&mut state, &summary);
    });
}

#[test]
fn other_incomplete_reasons_preserve_error_without_retry() {
    run(async {
        for reason in [
            "content_filter：服务端内容过滤",
            "error：供应商异常结束",
            "unexpected length in response",
        ] {
            let state = history(8, 96, false);
            let original = incomplete(reason, true);
            let failure = original.clone();
            let model =
                Rc::new(OutputModel::new(move |_, _| Some(failure.clone())));
            let result = builder(16384)
                .compress(&state, model.clone(), CancellationToken::new())
                .await;
            assert_eq!(result.unwrap_err(), original);
            assert_eq!(model.attempts.borrow().len(), 1);
        }
    });
}
