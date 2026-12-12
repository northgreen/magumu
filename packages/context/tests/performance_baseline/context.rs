//! Frozen projection, materialization, request preparation and budget paths.
use super::performance::{Report, WARMUP, timed};
use magumu_context::{
    ContextBuilder, ContextBuilderExt, ContextModel, MaterializationReason,
    MaterializedProjection, Message, ModelRequest, RecoveryState, Session,
    SessionContextExt, TokenInput,
};

struct Offline;
impl ContextModel for Offline {}
const SYSTEM: &str = "Offline performance fixture; preserve source messages.";
const LIVE: &str = "seeded test; local state only";

pub fn collect(report: &mut Report, size: usize) {
    let builder = ContextBuilder {
        limit: 1_000_000,
        output_reserve: 4096,
        margin: 1024,
    };
    for round in 0..report.samples + WARMUP {
        let session = fixture(size, round % 1000);
        sources(report, round, size, &session);
        projection(report, round, size, &builder, session);
    }
}

fn fixture(size: usize, seed: usize) -> Session {
    let messages = (0..size)
        .map(|index| {
            let role = if index % 2 == 0 { "user" } else { "assistant" };
            Message::text(
                role,
                format!(
                    "seed={seed:04}; message={index:04}; evidence={:016x}; {}",
                    (index as u64)
                        .wrapping_mul(6364136223846793005)
                        .wrapping_add(seed as u64),
                    "source text with UTF-8 数据 and exact ordinal. ".repeat(3),
                ),
            )
        })
        .collect();
    Session {
        id: 7,
        messages,
        summaries: vec![],
        context_tokens: 0,
        context_revision: 0,
        recovery: RecoveryState::default(),
    }
}

fn sources(report: &mut Report, round: usize, size: usize, session: &Session) {
    let mut copy = session.clone();
    let (ns, result) = timed(|| copy.synchronize_context());
    result.expect("synchronize stable sources");
    assert_eq!(copy.recovery.sources.len(), size);
    assert_eq!(copy.messages, session.messages);
    report.record(
        round,
        &format!("context.sources.{size}"),
        ns,
        "count",
        copy.recovery.sources.len() as u64,
    );
}

fn materialize(
    builder: &ContextBuilder,
    session: &Session,
) -> magumu_context::Result<MaterializedProjection> {
    builder.materialize_frozen(session, SYSTEM, LIVE, &[], &Offline, "offline")
}

fn projection(
    report: &mut Report,
    round: usize,
    size: usize,
    builder: &ContextBuilder,
    mut session: Session,
) {
    session.synchronize_context().unwrap();
    let original = session.messages.clone();
    let (ns, cold) = timed(|| materialize(builder, &session));
    let cold = cold.expect("cold materialization");
    assert_eq!(cold.materialization.reason, MaterializationReason::Initial);
    assert_eq!(cold.materialization.source_count, size);
    assert!(cold.tokens <= builder.budget().unwrap());
    verify_history(&cold.messages, &original).expect("cold original history");
    report.record(
        round,
        &format!("context.materialize.cold.{size}"),
        ns,
        "bytes",
        text_bytes(&cold.messages),
    );
    let expected = cold.messages;
    session.recovery.materialization_epoch = cold.materialization.epoch;
    session.recovery.materialized = Some(cold.materialization);
    let (ns, warm) = timed(|| materialize(builder, &session));
    let warm = warm.expect("warm materialization");
    assert_eq!(
        warm.materialization.reason,
        MaterializationReason::PrefixReplay
    );
    verify_history(&warm.messages, &original).expect("warm original history");
    assert_eq!(warm.messages, expected);
    assert_eq!(session.messages, original);
    report.record(
        round,
        &format!("context.materialize.warm.{size}"),
        ns,
        "bytes",
        text_bytes(&warm.messages),
    );
    build(report, round, size, builder, &session);
    request(report, round, size, warm.messages);
    budget(report, round, size, &session);
}

fn text_bytes(messages: &[Message]) -> u64 {
    messages
        .iter()
        .map(|message| message.content.len() as u64)
        .sum()
}

// This fixture has three prefix records and one final runtime record.
fn verify_history(
    projected: &[Message],
    original: &[Message],
) -> Result<(), &'static str> {
    if projected.len() != original.len() + 4 {
        return Err("projected history message count changed");
    }
    for (actual, source) in
        projected[3..3 + original.len()].iter().zip(original)
    {
        if actual.role != source.role {
            return Err("projected history role or order changed");
        }
        if actual.content != source.content {
            return Err("projected history content or order changed");
        }
        if actual != source {
            return Err("projected history metadata changed");
        }
    }
    Ok(())
}

#[test]
fn history_validation_rejects_shared_cold_and_warm_corruption() {
    let builder = ContextBuilder {
        limit: 1_000_000,
        output_reserve: 4096,
        margin: 1024,
    };
    let mut session = fixture(4, 17);
    session.synchronize_context().unwrap();
    let cold = materialize(&builder, &session).unwrap();
    session.recovery.materialization_epoch = cold.materialization.epoch;
    session.recovery.materialized = Some(cold.materialization);
    let warm = materialize(&builder, &session).unwrap();
    verify_history(&cold.messages, &session.messages).unwrap();
    verify_history(&warm.messages, &session.messages).unwrap();
    reject_shared_corruption(&cold.messages, &warm.messages, &session.messages);
}

fn reject_shared_corruption(
    cold: &[Message],
    warm: &[Message],
    original: &[Message],
) {
    let corruptions: [fn(&mut Vec<Message>); 5] = [
        |messages| {
            messages.remove(3);
        },
        |messages| messages.swap(3, 4),
        |messages| messages[3].content.clear(),
        |messages| messages[3].role = "assistant".into(),
        |messages| messages[4] = messages[3].clone(),
    ];
    for corrupt in corruptions {
        let mut broken_cold = cold.to_vec();
        let mut broken_warm = warm.to_vec();
        corrupt(&mut broken_cold);
        corrupt(&mut broken_warm);
        assert_eq!(broken_cold, broken_warm, "shared defect fixture");
        assert!(verify_history(&broken_cold, original).is_err());
        assert!(verify_history(&broken_warm, original).is_err());
    }
}

fn build(
    report: &mut Report,
    round: usize,
    size: usize,
    builder: &ContextBuilder,
    session: &Session,
) {
    let (ns, result) =
        timed(|| builder.build(session, SYSTEM, LIVE, &[], &Offline));
    let (messages, tokens) = result.expect("budgeted history projection");
    assert_eq!(&messages[2..], session.messages.as_slice());
    assert!(tokens > 0 && tokens <= builder.budget().unwrap());
    report.record(
        round,
        &format!("context.project.{size}"),
        ns,
        "bytes",
        text_bytes(&messages),
    );
}

fn request(
    report: &mut Report,
    round: usize,
    size: usize,
    messages: Vec<Message>,
) {
    let input = TokenInput::Request {
        messages: messages.clone(),
        tools: vec![],
    };
    let (ns, snapshot) = timed(|| magumu_context::counting::snapshot(&input));
    let tokens = snapshot.expect("neutral token snapshot").base();
    assert_eq!(tokens, Offline.input_tokens(&messages, &[]).unwrap());
    assert!(tokens > 0);
    report.record(
        round,
        &format!("context.tokens.{size}"),
        ns,
        "count",
        tokens as u64,
    );
    let request = ModelRequest {
        audit: None,
        thinking: None,
        cache_key: None,
        messages,
        tools: vec![],
        output_limit: Some(4096),
    };
    let (ns, bytes) = timed(|| serde_json::to_vec(&request));
    let bytes = bytes.expect("serialize frozen model request");
    let decoded: ModelRequest = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(decoded.messages, request.messages);
    assert_eq!(decoded.output_limit, Some(4096));
    report.record(
        round,
        &format!("context.request.serialize.{size}"),
        ns,
        "bytes",
        bytes.len() as u64,
    );
}

fn budget(report: &mut Report, round: usize, size: usize, session: &Session) {
    let tight = ContextBuilder {
        limit: 64,
        output_reserve: 8,
        margin: 8,
    };
    assert_eq!(tight.budget().unwrap(), 48);
    let (ns, needed) =
        timed(|| tight.needs_compression(session, SYSTEM, LIVE, &[], &Offline));
    assert!(needed, "history exceeds the 48-token compression threshold");
    report.record(
        round,
        &format!("context.compression.prepare.{size}"),
        ns,
        "count",
        u64::from(needed),
    );
    let mut pressure = session.clone();
    pressure.recovery.stats.measured_input_tokens = tight.budget().unwrap() + 1;
    let (ns, reclaim) = timed(|| tight.reclaim_opportunity(&pressure));
    assert!(reclaim.expect("reclaim preparation"));
    report.record(
        round,
        &format!("context.reclaim.prepare.{size}"),
        ns,
        "count",
        1,
    );
}
