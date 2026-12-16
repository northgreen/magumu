//! 中断调用压缩回归：来源坐标、摘要准入及原文工具组。
use super::*;
use crate::{
    LocalFuture, RecoveryError, RecoveryResult, RecoveryState, ToolCall,
};
use proptest::prelude::*;
use std::cell::RefCell;

#[derive(Default)]
struct Summarizer {
    requests: RefCell<Vec<ModelRequest>>,
}
impl Model for Summarizer {
    fn generate(
        &self,
        request: ModelRequest,
        events: mpsc::Sender<ModelEvent>,
        _: CancellationToken,
    ) -> LocalFuture<Result<()>> {
        self.requests.borrow_mut().push(request);
        Box::pin(async move {
            events
                .send(ModelEvent::Text("历史工作摘要".into()))
                .await
                .unwrap();
            events.send(ModelEvent::Finished).await.unwrap();
            Ok(())
        })
    }

    fn input_tokens(
        &self,
        messages: &[Message],
        _: &[ToolSpec],
    ) -> Result<usize> {
        // 事故的压力来自保留的历史助手消息，缩短正文仍占预算。
        Ok(messages
            .iter()
            .map(|message| {
                if message.role == "assistant"
                    && !message.content.starts_with("Historical notes")
                {
                    1000
                } else {
                    1
                }
            })
            .sum())
    }
}

pub(super) fn session(messages: Vec<Message>) -> Session {
    Session {
        id: 166,
        messages,
        summaries: vec![],
        context_tokens: 0,
        context_revision: 0,
        recovery: RecoveryState::default(),
    }
}

pub(super) fn call(run: u64, ids: &[&str]) -> Message {
    let mut message = Message::text("assistant", "工具调用");
    message.run = Some(run);
    message.calls = ids
        .iter()
        .map(|id| ToolCall {
            id: (*id).into(),
            name: "fs.search".into(),
            arguments: serde_json::json!({}),
        })
        .collect();
    message
}

pub(super) fn result(run: u64, id: &str) -> Message {
    let mut message = Message::text("tool", "原始工具结果");
    message.run = Some(run);
    message.call_id = Some(id.into());
    message
}

fn builder() -> AlgorithmBuilder {
    AlgorithmBuilder {
        limit: 12000,
        output_reserve: 2000,
        margin: 0,
    }
}

fn compress(session: &Session, model: Rc<Summarizer>) -> Summary {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    tokio::task::LocalSet::new().block_on(&runtime, async {
        builder()
            .compress(session, model, CancellationToken::new())
            .await
            .unwrap()
            .unwrap()
    })
}

#[test]
fn run424_orphan_at159_compresses_through517_and_fits_budget() {
    // 2026-12-12：session166共521条，Run234在ordinal159缺失回执。
    let messages = (0..521)
        .map(|ordinal| {
            if ordinal == 159 {
                call(234, &["orphan-fs-search"])
            } else if ordinal % 2 == 0 {
                Message::text("user", "继续")
            } else {
                Message::text("assistant", "已完成工作及证据")
            }
        })
        .collect();
    let mut session = session(messages);
    synchronize(&mut session).unwrap();
    let raw = serde_json::to_value(&session.messages).unwrap();
    let sources = serde_json::to_value(&session.recovery.sources).unwrap();
    let original_digest = digest(&session.messages);
    let model = Rc::new(Summarizer::default());
    assert!(matches!(
        builder().build(&session, "", "", &[], model.as_ref()),
        Err(Error::ContextBudgetExceeded),
    ));
    let summary = compress(&session, model.clone());
    assert_eq!((summary.start, summary.end), (0, 517));
    assert_eq!(summary.source_digest, digest(&session.messages[..517]));
    let input = model
        .requests
        .borrow()
        .iter()
        .map(|request| request.messages[1].content.clone())
        .collect::<String>();
    assert!(input.contains("[message 159] assistant"));
    assert!(input.contains("[message 160] user"));
    assert!(input.contains("[message 516] user"));
    assert!(!input.contains("[message 517]"));
    assert!(input.contains("[derived interrupted result] tool"));
    assert!(input.contains("Interrupted"));
    assert!(input.contains("Run: Some(234)"));
    assert!(input.contains("Call ID: Some(\"orphan-fs-search\")"));
    publish(&mut session, &summary).unwrap();
    session.summaries.push(summary);
    let (_, tokens) = builder()
        .build(&session, "", "", &[], model.as_ref())
        .unwrap();
    assert!(tokens <= builder().budget().unwrap());
    assert_eq!(serde_json::to_value(&session.messages).unwrap(), raw);
    assert_eq!(digest(&session.messages), original_digest);
    assert_eq!(
        serde_json::to_value(&session.recovery.sources).unwrap(),
        sources,
    );
    let plan = HistorianPlan::closed(session, vec![1024]);
    assert_eq!(plan.end, 517);
    plan.validate().unwrap();
}

/// 沿自动压缩的正式发布入口校验来源，并排队回收。
pub(super) fn publish(
    session: &mut Session,
    summary: &Summary,
) -> RecoveryResult<()> {
    let generation = session.recovery.historian_generation;
    let candidate = crate::Compartment {
        level: 1,
        sources: session.recovery.sources[summary.start..summary.end]
            .iter()
            .map(|entry| entry.reference.clone())
            .collect(),
        source_revision: session.context_revision,
        digest: summary.source_digest,
        text: summary.text.clone(),
        generator: summary.generator.clone(),
        budget: 65536,
        generation,
    };
    session.recovery.publish_compartment(
        &session.messages,
        session.context_revision,
        generation,
        candidate,
    )
}

#[test]
fn publication_accepts_confirmed_interruption_and_rejects_open_tail() {
    let mut session = session(vec![
        call(234, &["missing", "done"]),
        result(234, "done"),
        Message::text("user", "继续"),
        call(235, &["active"]),
    ]);
    synchronize(&mut session).unwrap();
    let candidate = |start, end| Summary {
        start,
        end,
        source_digest: digest(&session.messages[start..end]),
        text: "摘要".into(),
        generator: "test".into(),
        active: true,
    };
    let confirmed = candidate(0, 2);
    let partial = candidate(1, 2);
    let active = candidate(3, 4);
    let raw = serde_json::to_value(&session).unwrap();
    assert_eq!(
        publish(&mut session, &partial),
        Err(RecoveryError::InvalidSummary)
    );
    assert_eq!(
        publish(&mut session, &active),
        Err(RecoveryError::InvalidSummary)
    );
    assert_eq!(serde_json::to_value(&session).unwrap(), raw);
    publish(&mut session, &confirmed).unwrap();
    assert_eq!(session.recovery.compartments.len(), 1);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]

    #[test]
    fn interrupted_prefix_keeps_partial_results_and_raw_ordinals(
        ids in prop::collection::btree_set("[a-z]{1,8}", 1..7),
        completed in 0usize..7,
        turns in 8usize..30,
        run in 1u64..1000,
    ) {
        let ids: Vec<_> = ids.iter().map(String::as_str).collect();
        let mut messages = vec![call(run, &ids)];
        for id in ids.iter().take(completed) {
            messages.push(result(run, id));
        }
        let next = messages.len();
        for _ in 0..turns {
            messages.push(Message::text("user", "继续"));
            messages.push(Message::text("assistant", "完成"));
        }
        let mut session = session(messages);
        synchronize(&mut session).unwrap();
        let raw = serde_json::to_value(&session.messages).unwrap();
        let model = Rc::new(Summarizer::default());
        let summary = compress(&session, model.clone());
        prop_assert_eq!(summary.end, session.messages.len() - 4);
        prop_assert_eq!(summary.source_digest,
            digest(&session.messages[..summary.end]));
        let requests = model.requests.borrow();
        let input = requests.iter()
            .map(|request| request.messages[1].content.clone())
            .collect::<String>();
        prop_assert_eq!(
            input.matches("[derived interrupted result]").count(),
            ids.len().saturating_sub(completed),
        );
        prop_assert_eq!(input.matches("原始工具结果").count(),
            completed.min(ids.len()));
        for id in &ids {
            let result_id = format!("Call ID: Some({id:?})");
            prop_assert_eq!(input.matches(&result_id).count(), 1);
        }
        let marker = format!("[message {next}] user");
        prop_assert!(input.contains(&marker));
        prop_assert_eq!(serde_json::to_value(&session.messages).unwrap(), raw);
    }

    #[test]
    fn active_tail_stays_out_and_tombstones_drop_whole_raw_groups(
        completed in any::<bool>(),
        deleted in 0usize..3,
        tail in 4usize..12,
    ) {
        let mut messages = vec![call(7, &["a", "b"]), result(7, "a")];
        if completed {
            messages.push(result(7, "b"));
        }
        let group_end = messages.len();
        messages.push(Message::text("user", "中断后继续"));
        messages.extend((0..tail).map(|_| Message::text("user", "保留")));
        messages.push(call(8, &["active"]));
        let mut session = session(messages);
        synchronize(&mut session).unwrap();
        let index = deleted % group_end;
        let source = session.recovery.sources[index].reference.message;
        session.recovery.deleted_sources.push(source);
        let end = HistorianPlan::closed(session.clone(), vec![1024]).end;
        prop_assert!(end <= session.messages.len() - 4);
        prop_assert_eq!(available_range(&session, end).unwrap(),
            group_end..end);
        prop_assert_eq!(available_range(&session, group_end).unwrap(),
            group_end..group_end);
        prop_assert!(matches!(
            available_range(&session, session.messages.len()),
            Err(RecoveryError::InvalidSummary),
        ));
        prop_assert!(matches!(available_range(&session, 1),
            Err(RecoveryError::InvalidSummary)));
        let model = Rc::new(Summarizer::default());
        let summary = compress(&session, model);
        prop_assert_eq!((summary.start, summary.end), (group_end, end));
        prop_assert_eq!(summary.source_digest,
            digest(&session.messages[group_end..end]));
    }

    #[test]
    fn same_call_id_is_paired_with_its_run(
        run in 1u64..1000,
        id in "[a-z]{1,12}",
        fault in 0u8..3,
    ) {
        let mut messages = vec![
            call(run, &[&id]), Message::text("user", "继续"),
            call(run + 1, &[&id]), result(run + 1, &id),
        ];
        let session = session(messages.clone());
        prop_assert_eq!(available_range(&session, 4).unwrap(), 0..4);
        let mut history = messages.clone();
        history.extend((0..8).map(|_| Message::text("user", "保留")));
        let model = Rc::new(Summarizer::default());
        let summary = compress(
            &super::compression_tests::session(history), model.clone(),
        );
        prop_assert_eq!(summary.end, 8);
        let requests = model.requests.borrow();
        let input = requests.iter()
            .map(|request| request.messages[1].content.clone())
            .collect::<String>();
        prop_assert_eq!(
            input.matches("[derived interrupted result]").count(), 1,
        );
        let first_run = format!("Run: Some({run})");
        let second_run = format!("Run: Some({})", run + 1);
        let derived = input.split("[derived interrupted result]")
            .nth(1).unwrap().split("[message").next().unwrap();
        prop_assert!(derived.contains(&first_run));
        prop_assert!(!derived.contains(&second_run));
        prop_assert!(input.contains(&second_run));
        let duplicate = messages[0].calls[0].clone();
        match fault {
            0 => messages.push(result(run + 1, &id)),
            1 => messages[3] = result(run, &id),
            _ => messages[2].calls.push(duplicate),
        }
        let session = super::compression_tests::session(messages);
        prop_assert!(matches!(available_range(&session, 4),
            Err(RecoveryError::InvalidSummary)));
    }
}

#[test]
fn compression_plan_freezes_interruption_at_exclusive_boundary() {
    let state = session(vec![
        call(17, &["pending"]),
        Message::text("user", "closes pending call"),
        Message::text("assistant", "two"),
        Message::text("user", "three"),
        Message::text("assistant", "four"),
    ]);

    // The first retained message can prove closure without being readable
    // through the summary's authorized range.
    let plan = compression_range_with_boundary(&state, |ordinal| ordinal == 0)
        .unwrap();
    assert_eq!(plan, (0..1, true));
    assert_eq!(
        compression_range_with_boundary(&state, |_| false).unwrap(),
        (1..1, false)
    );
}

#[test]
fn staged_summary_matches_published_history_without_replacing_originals() {
    let mut original = session(vec![
        Message::text("user", "retain this request"),
        call(17, &["interrupted"]),
        Message::text("assistant", "latest reply"),
    ]);
    synchronize(&mut original).unwrap();
    let summary = Summary {
        start: 0,
        end: 2,
        source_digest: digest(&original.messages[..2]),
        text: "summary".into(),
        generator: "test".into(),
        active: true,
    };
    let publication =
        crate::SummaryPublication::stage(&original, summary.clone()).unwrap();
    let system = crate::PromptInstructions::interactive("system");
    let model = Summarizer::default();
    let budget = crate::ContextBuilder {
        limit: 12000,
        output_reserve: 2000,
        margin: 0,
    };
    let staged = publication
        .project(&original, &system, "", &[])
        .unwrap()
        .build(&budget, &[], &model)
        .unwrap();
    let mut reference = original.clone();
    publish(&mut reference, &summary).unwrap();
    reference.summaries.push(summary);
    let (messages, tokens, indices) = builder()
        .build_indexed(&reference, &system.assemble(), "", &[], &model)
        .unwrap();
    assert_eq!(
        (staged.messages, staged.tokens, staged.source_indices),
        (messages, tokens, indices)
    );

    let bodies = original.messages.as_ptr();
    publication.apply(&mut original).unwrap();
    assert_eq!(bodies, original.messages.as_ptr());
    assert_eq!(
        serde_json::to_value(original).unwrap(),
        serde_json::to_value(reference).unwrap()
    );
}
