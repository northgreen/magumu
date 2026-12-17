//! 冻结摘要的读取、重试、来源与容量回归。
use super::super::compression_tests::{call, result};
use super::super::{
    SUMMARY_SYSTEM, digest, render_source_group, source_groups,
};
use super::fragments::MERGE_PROMPT;
use super::*;
use crate::{
    ContextBuilder, FrozenSummaryLimits, LocalFuture, Message, ModelRequest,
    SummaryEvent, TokenInput, compress_frozen,
};
use proptest::prelude::*;
use std::{
    cell::{Cell, RefCell},
    ops::Range,
    time::Duration,
};
use tokio::sync::mpsc;

const LENGTH: &str = "length：达到输出长度上限";
type Reads = Rc<RefCell<Vec<SummaryGroupRequest>>>;

struct Source<F> {
    read: F,
    reads: Reads,
}

impl<F: Fn(usize) -> FrozenSummaryGroup> FrozenSummarySource for Source<F> {
    fn read_group(
        &self,
        request: SummaryGroupRequest,
        _: CancellationToken,
    ) -> LocalFuture<Result<FrozenSummaryGroup>> {
        self.reads.borrow_mut().push(request);
        let group = (self.read)(request.start);
        Box::pin(async move { Ok(group) })
    }
}

struct Request {
    body: String,
    output: usize,
    reads: usize,
    success: bool,
}

struct Probe {
    reads: Reads,
    failures: Vec<Option<Error>>,
    requests: RefCell<Vec<Request>>,
    estimates: Cell<usize>,
}

impl Probe {
    fn new(reads: &Reads, failures: Vec<Option<Error>>) -> Rc<Self> {
        Rc::new(Self {
            reads: reads.clone(),
            failures,
            requests: RefCell::default(),
            estimates: Cell::default(),
        })
    }
}

impl ContextModel for Probe {
    fn estimate(&self, input: TokenInput) -> LocalFuture<Result<usize>> {
        let TokenInput::Request { messages, tools } = input else {
            panic!("冻结摘要只计数完整请求");
        };
        assert!(tools.is_empty());
        self.estimates.set(self.estimates.get() + 1);
        let count = messages.iter().map(|message| message.content.len()).sum();
        Box::pin(async move { Ok(count) })
    }

    fn generate(
        &self,
        request: ModelRequest,
        events: mpsc::Sender<SummaryEvent>,
        _: CancellationToken,
    ) -> LocalFuture<Result<()>> {
        assert!(request.tools.is_empty());
        let body = request.messages[1].content.clone();
        let mut requests = self.requests.borrow_mut();
        let failure = self.failures.get(requests.len()).cloned().flatten();
        let part = if failure.is_some() {
            "discard partial".into()
        } else if body.starts_with(MERGE_PROMPT) {
            "合".repeat(8)
        } else {
            "证".repeat(16)
        };
        requests.push(Request {
            body,
            output: request.output_limit.unwrap(),
            reads: self.reads.borrow().len(),
            success: failure.is_none(),
        });
        Box::pin(async move {
            let result = failure.map_or(Ok(()), Err);
            events.send(SummaryEvent::Text(part)).await.unwrap();
            events
                .send(SummaryEvent::End(result.clone()))
                .await
                .unwrap();
            result
        })
    }
}

fn local<T>(future: impl std::future::Future<Output = T>) -> T {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    tokio::task::LocalSet::new().block_on(&runtime, async {
        tokio::time::timeout(Duration::from_secs(5), future)
            .await
            .expect("冻结摘要未完成或未排空")
    })
}

fn group(start: usize, messages: Vec<Message>) -> FrozenSummaryGroup {
    FrozenSummaryGroup {
        start,
        messages,
        end: SummaryGroupEnd::Complete,
    }
}

fn input(
    builder: &ContextBuilder,
    range: Range<usize>,
) -> FrozenSummaryInput<'_> {
    FrozenSummaryInput {
        session: 42,
        project: "frozen-project",
        absolute_total: range.end + 4,
        range,
        builder,
        output_limit: None,
        limits: FrozenSummaryLimits {
            read_bytes: 4096,
            input_bytes: 4096,
            summary_bytes: 4096,
        },
    }
}

fn builder() -> ContextBuilder {
    ContextBuilder {
        limit: 65_536,
        output_reserve: 8192,
        margin: 32,
    }
}

fn rejected() -> Error {
    Error::Host(Box::new(magumu_session_api::Error::ModelHttp {
        status: 400,
        code: Some("context_length_exceeded".into()),
        message: "number of input tokens (66000) has exceeded \
                  max_prompt_tokens (65536) limit."
            .into(),
        retry_after_ms: None,
    }))
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(12))]
    #[test]
    fn frozen_summary_retries_without_rereading_or_changing_ordinals(
        base in 10usize..10000,
        text in ".{1,32}",
    ) {
        let mut original = vec![call(42, &["done", "missing"]), result(42, "done")];
        original.extend((2..6).map(|offset| Message::text("user", format!("{offset} {text}"))));
        // 旧分组器使用下一条原文确认中断；旧渲染器提供独立的坐标参照。
        let mut history = vec![Message::text("user", "更早的原文"); base];
        history.extend(original.iter().cloned());
        let end = base + original.len();
        let expected = source_groups(&history, base..end).unwrap().concat();
        let reads = Reads::default();
        let source = Source {
            reads: reads.clone(),
            read: |start| {
                if start == base {
                    return FrozenSummaryGroup {
                        end: SummaryGroupEnd::Interrupted,
                        ..group(start, original[..2].to_vec())
                    };
                }
                group(start, vec![original[start - base].clone()])
            },
        };
        let length = Error::ModelIncomplete { reason: LENGTH.into() };
        let model = Probe::new(&reads, vec![Some(rejected()), Some(length.clone()), Some(length)]);
        let summary = local(compress_frozen(
            input(&builder(), base..end), &source, model.clone(), CancellationToken::new(),
        )).unwrap().unwrap();

        assert_eq!((summary.start, summary.end), (base, end));
        assert_eq!(summary.source_digest, digest(&original));
        assert!(!summary.text.contains("discard partial"));
        let seen = reads.borrow();
        assert_eq!(seen.iter().map(|r| r.start).collect::<Vec<_>>(),
            std::iter::once(base).chain(base + 2..end).collect::<Vec<_>>());
        assert!(seen.iter().all(|r| r.end == end && r.max_bytes == 4096));
        let attempts = model.requests.borrow();
        assert_eq!(attempts[0].output, 4096);
        assert_eq!(attempts[1].output, 4096);
        assert_eq!(attempts[2].output, 8192);
        assert_eq!(attempts[3].output, 8192);
        assert!(attempts[1].body.len() < attempts[0].body.len());
        assert!(attempts[3].body.len() < attempts[2].body.len());
        let accepted = attempts.iter().filter(|r| r.success)
            .map(|r| r.body.as_str()).collect::<String>();
        assert_eq!(accepted, expected);
        assert!(accepted.contains("[derived interrupted result] tool"));
    }
}

#[test]
fn frozen_summary_estimates_the_complete_byte_bounded_candidate_once() {
    let range = 0..64;
    let reads = Reads::default();
    let source = Source {
        read: |start| group(start, vec![Message::text("assistant", "text")]),
        reads: reads.clone(),
    };
    let model = Probe::new(&reads, vec![]);
    let builder = builder();
    let mut config = input(&builder, range.clone());
    config.limits.input_bytes = 64 * 1024;
    local(compress_frozen(
        config,
        &source,
        model.clone(),
        CancellationToken::new(),
    ))
    .unwrap()
    .unwrap();
    assert_eq!(reads.borrow().len(), range.len());
    assert_eq!(model.requests.borrow().len(), 1);
    assert_eq!(model.estimates.get(), 1);
}

#[test]
fn frozen_summary_limits_lookahead_and_merges_without_replaying_leaves() {
    let range = 100..132;
    let message = || Message::text("assistant", "x".repeat(260));
    let reads = Reads::default();
    let source = Source {
        read: |start| group(start, vec![message()]),
        reads: reads.clone(),
    };
    let builder = builder();
    let mut config = input(&builder, range.clone());
    config.limits.input_bytes =
        render_source_group(&[message()], 0..1).len() + 2;
    config.limits.summary_bytes = summary_header(&range).len() + 100;
    let limits = config.limits;
    let model = Probe::new(&reads, vec![]);
    let summary = local(compress_frozen(
        config,
        &source,
        model.clone(),
        CancellationToken::new(),
    ))
    .unwrap()
    .unwrap();

    assert_eq!(reads.borrow().len(), range.len());
    assert!(summary.text.len() <= limits.summary_bytes);
    let requests = model.requests.borrow();
    assert_eq!(requests[0].reads, 2);
    assert_eq!(requests[0].body.matches("[message ").count(), 1);
    assert!(requests.iter().all(|r| r.body.len() <= limits.input_bytes));
    let (merges, leaves): (Vec<_>, Vec<_>) = requests
        .iter()
        .partition(|r| r.body.starts_with(MERGE_PROMPT));
    assert!(merges.len() > 1);
    assert_eq!(leaves.len(), range.len());
    for (leaf, ordinal) in leaves.into_iter().zip(range) {
        assert!(leaf.body.starts_with(&format!("[message {ordinal}] ")));
    }
}

#[test]
fn frozen_summary_reports_exact_single_group_limits_before_generation() {
    let reads = Reads::default();
    let message = Message::text("user", "证据\n原文");
    let source = Source {
        read: |start| group(start, vec![message.clone()]),
        reads: reads.clone(),
    };
    let model = Probe::new(&reads, vec![]);
    let raw = serde_json::to_vec(&[&message]).unwrap().len();
    let rendered =
        render_source_group(std::slice::from_ref(&message), 0..1).len();
    let wide = builder();
    let mut tight = builder();
    tight.limit = tight.output_reserve + tight.margin + 1;
    let verify = |config, stage, actual, limit| {
        let failure = local(compress_frozen(
            config,
            &source,
            model.clone(),
            CancellationToken::new(),
        ))
        .unwrap_err();
        assert_eq!(failure, exceeded(stage, 0, actual, limit));
        assert!(model.requests.borrow().is_empty());
    };
    let mut config = input(&wide, 0..1);
    config.limits.read_bytes = raw - 1;
    verify(config, SummaryLimitStage::ReadBytes, raw, raw - 1);
    let mut config = input(&wide, 0..1);
    config.limits.input_bytes = rendered - 1;
    verify(
        config,
        SummaryLimitStage::GroupInputBytes,
        rendered,
        rendered - 1,
    );
    verify(
        input(&tight, 0..1),
        SummaryLimitStage::GroupInputTokens,
        SUMMARY_SYSTEM.len() + rendered,
        1,
    );
}

#[test]
fn frozen_summary_keeps_original_single_group_provider_failure() {
    let reads = Reads::default();
    let source = Source {
        read: |start| group(start, vec![Message::text("user", "原文")]),
        reads: reads.clone(),
    };
    let original = rejected();
    let model = Probe::new(&reads, vec![Some(original.clone())]);
    let failure = local(compress_frozen(
        input(&builder(), 7..8),
        &source,
        model.clone(),
        CancellationToken::new(),
    ))
    .unwrap_err();
    assert_eq!(failure, original);
    assert_eq!(reads.borrow().len(), 1);
    assert_eq!(model.requests.borrow().len(), 1);
}

#[test]
fn frozen_summary_rejects_cross_run_result_and_open_group() {
    let reads = Reads::default();
    for messages in [
        vec![call(42, &["done"]), result(43, "done")],
        vec![call(42, &["open"]), Message::text("user", "下一组")],
    ] {
        let source = Source {
            read: |start| group(start, messages.clone()),
            reads: reads.clone(),
        };
        let model = Probe::new(&reads, vec![]);
        let failure = local(compress_frozen(
            input(&builder(), 7..9),
            &source,
            model.clone(),
            CancellationToken::new(),
        ))
        .unwrap_err();
        assert!(matches!(failure, Error::Protocol(_)));
        assert!(model.requests.borrow().is_empty());
    }
}
