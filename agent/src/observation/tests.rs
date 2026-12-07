//! 用生成数据直接核验有界收集、用量快照与终态。
use super::*;
use crate::content::{Call, ImageRef};
use crate::model::{Finish, Replay};
use composition_compat::{ComponentValue, Data};
use proptest::prelude::*;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(16))]
    #[test]
    fn usage_is_absolute_and_retains_unknown(
        input in 0u64..100_000, output in 0u64..100_000,
        read in any::<Option<u64>>(), write in any::<Option<u64>>(),
        reasoning in any::<Option<u64>>(),
    ) {
        let read = read.map(|value| value % (input + 1));
        let write = write.map(|value|
            value % (input - read.unwrap_or(0) + 1));
        let reasoning = reasoning.map(|value| value % (output + 1));
        let usage = Usage { input, output, cache_read: read,
            cache_write: write, reasoning };
        let collector = Collector::default();
        collector.accept(ModelEvent::Usage(Usage {
            input: 1, output: 1, cache_read: Some(0),
            cache_write: Some(0), reasoning: Some(0),
        })).unwrap();
        collector.accept(ModelEvent::Usage(usage.clone())).unwrap();
        collector.accept(ModelEvent::Finish(Finish::stop())).unwrap();
        prop_assert_eq!(collector.finish().usage, usage.clone());
        let wire = usage.clone().into_value().unwrap();
        prop_assert_eq!(Usage::from_value(wire).unwrap(), usage);
        prop_assert_ne!(Usage::default(), Usage {
            cache_read: Some(0), ..Usage::default()
        });
    }
    #[test]
    fn usage_rejects_overflow_and_excess(input in 0u64..u64::MAX) {
        let invalid = Usage { input, output: 0, cache_read: Some(input),
            cache_write: Some(1), reasoning: None };
        prop_assert!(invalid.validate().is_err());
        let overflow = Usage { input: u64::MAX, output: 0,
            cache_read: Some(u64::MAX), cache_write: Some(1),
            reasoning: None };
        prop_assert!(overflow.validate().is_err());
        let excess = Usage { input, output: input,
            reasoning: Some(input + 1), ..Usage::default()
        };
        prop_assert!(excess.validate().is_err());
        let collector = Collector::default();
        let known = Usage::default();
        collector.accept(ModelEvent::Usage(known.clone())).unwrap();
        prop_assert!(collector.accept(ModelEvent::Usage(invalid)).is_err());
        prop_assert_eq!(collector.finish().usage, known);
    }
    #[test]
    fn exact_text_limit_preserves_partial(prefix in 0usize..MAX_BODY_BYTES) {
        let collector = Collector::default();
        collector.accept(ModelEvent::Delta("a".repeat(prefix))).unwrap();
        collector.accept(ModelEvent::Delta(
            "b".repeat(MAX_BODY_BYTES - prefix),
        )).unwrap();
        let failure = collector.accept(ModelEvent::Delta("界".into()))
            .unwrap_err();
        prop_assert_eq!(failure.code.as_str(), "body_limit");
        let completed = collector.finish();
        prop_assert_eq!(completed.message.text.len(), MAX_BODY_BYTES);
        prop_assert!(completed.failure.is_some());
    }
    #[test]
    fn call_limit_preserves_accepted_prefix(prefix in "[a-z]{1,12}") {
        let collector = Collector::default();
        for index in 0..MAX_CALLS {
            collector.accept(ModelEvent::Call(Call {
                id: InvocationId(format!("{prefix}-{index}")),
                tool: "tool".into(), arguments: Data::Null,
            })).unwrap();
        }
        let error = collector.accept(ModelEvent::Call(Call {
            id: InvocationId(format!("{prefix}-overflow")),
            tool: "tool".into(), arguments: Data::Null,
        })).unwrap_err();
        prop_assert_eq!(error.code.as_str(), "call_limit");
        prop_assert_eq!(collector.finish().message.calls.len(), MAX_CALLS);
    }
    #[test]
    fn replay_wire_preserves_payload_and_debug_hides_it(
        secret in "secret_[a-zA-Z0-9]{12,64}",
    ) {
        let replay = Replay { domain: "provider".into(),
            value: Data::List(vec![Data::String(secret.clone())]) };
        let debug = format!("{replay:?}");
        prop_assert!(!debug.contains(&secret));
        let wire = replay.clone().into_value().unwrap();
        prop_assert_eq!(Replay::from_value(wire).unwrap(), replay.clone());
        let collector = Collector::default();
        collector.accept(ModelEvent::Replay(replay.clone())).unwrap();
        let failure = collector.accept(ModelEvent::Replay(replay.clone()))
            .unwrap_err();
        prop_assert_eq!(failure.code.as_str(), "duplicate_replay");
        let message = collector.finish().message;
        prop_assert_eq!(message.replay.as_ref(), Some(&replay));
        let message_debug = format!("{message:?}");
        prop_assert!(!message_debug.contains(&secret));
    }
    #[test]
    fn terminal_mapping_and_reason_bound(index in 0usize..6,
        raw in prop::collection::vec(any::<char>(), 129..256),
    ) {
        let reason = [StopReason::Stop, StopReason::ToolUse, StopReason::Length,
            StopReason::ContentFilter, StopReason::Error, StopReason::Aborted]
            [index];
        let collector = Collector::default();
        if reason == StopReason::ToolUse {
            collector.accept(ModelEvent::Call(Call {
                id: InvocationId("terminal".into()), tool: "tool".into(),
                arguments: Data::Null,
            })).unwrap();
        }
        let result = collector.accept(ModelEvent::Finish(Finish {
            reason, raw_reason: Some(raw.iter().collect()),
        }));
        let completed = collector.finish();
        let finish = completed.message.finish.unwrap();
        prop_assert_eq!(finish.reason, reason);
        prop_assert_eq!(finish.raw_reason.unwrap().chars().count(), 128);
        match reason {
            StopReason::Stop | StopReason::ToolUse => {
                prop_assert!(result.is_ok());
                prop_assert!(completed.failure.is_none());
            },
            StopReason::Aborted => {
                prop_assert_eq!(result.unwrap_err().kind,
                    FailureKind::Cancelled);
            },
            _ => { prop_assert!(result.is_err()); },
        }
    }
    #[test]
    fn image_metadata_roundtrips_as_data(
        digest in "[0-9a-f]{64}", width in 1u32..u32::MAX,
        height in 1u32..u32::MAX, bytes in 1u64..u64::MAX,
        source in ".{0,64}",
    ) {
        let image = ImageRef { digest, mime: "image/png".into(), width,
            height, bytes, source: format!("/label/{source}") };
        let wire = image.clone().into_value().unwrap();
        prop_assert_eq!(ImageRef::from_value(wire).unwrap(), image);
    }
}
#[test]
fn terminal_rejects_duplicate_and_followup_events() {
    let collector = Collector::default();
    collector
        .accept(ModelEvent::Finish(Finish::stop()))
        .unwrap();
    let error = collector
        .accept(ModelEvent::Finish(Finish::stop()))
        .unwrap_err();
    assert_eq!(error.code, "duplicate_finish");
    let error = collector
        .accept(ModelEvent::Usage(Usage::default()))
        .unwrap_err();
    assert_eq!(error.code, "event_after_finish");
    assert!(collector.finish().failure.is_some());
}
