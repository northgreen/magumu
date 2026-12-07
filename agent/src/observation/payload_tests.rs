//! 所有保存载荷共享同一预算，拒绝事件保持已接受前缀完整。
use super::*;
use crate::content::{Call, ContentBlock};
use crate::model::Replay;
use composition_compat::Data;
use proptest::prelude::*;
use std::collections::BTreeMap;

fn event(kind: u8, bytes: usize) -> ModelEvent {
    let data = Data::Map(BTreeMap::from([(
        "payload".into(),
        Data::List(vec![Data::Bytes(vec![7; bytes])]),
    )]));
    match kind {
        0 => ModelEvent::Content(ContentBlock::Data(data)),
        1 => ModelEvent::Call(Call {
            id: InvocationId("bounded-call".into()),
            tool: "bounded".into(),
            arguments: data,
        }),
        _ => ModelEvent::Replay(Replay {
            domain: "bounded".into(),
            value: data,
        }),
    }
}
proptest! {
    #![proptest_config(ProptestConfig::with_cases(12))]
    #[test]
    fn nested_payload_exact_boundary_preserves_prefix(
        prefix in ".{0,64}", kind in 0u8..3,
    ) {
        let collector = Collector::default();
        collector.accept(ModelEvent::Delta(prefix.clone())).unwrap();
        let header = crate::payload_budget::measure(&event(kind, 0),
            MAX_BODY_BYTES).unwrap();
        let capacity = MAX_BODY_BYTES - prefix.len() - header;
        collector.accept(event(kind, capacity)).unwrap();
        let error = collector.accept(ModelEvent::Content(
            ContentBlock::Data(Data::Null),
        )).unwrap_err();
        prop_assert_eq!(error.code.as_str(), "body_limit");
        let completed = collector.finish();
        prop_assert_eq!(completed.message.text, prefix);
        match kind {
            0 => {
                prop_assert_eq!(completed.message.content.len(), 1);
                prop_assert!(completed.message.calls.is_empty());
                prop_assert!(completed.message.replay.is_none());
            },
            1 => {
                prop_assert_eq!(completed.message.calls.len(), 1);
                prop_assert!(completed.message.content.is_empty());
                prop_assert!(completed.message.replay.is_none());
            },
            _ => {
                prop_assert!(completed.message.replay.is_some());
                prop_assert!(completed.message.calls.is_empty());
                prop_assert!(completed.message.content.is_empty());
            },
        }
    }
    #[test]
    fn oversize_event_is_rejected_atomically(
        prefix in ".{1,64}", excess in 1usize..128, kind in 0u8..3,
    ) {
        let collector = Collector::default();
        collector.accept(ModelEvent::Delta(prefix.clone())).unwrap();
        let header = crate::payload_budget::measure(&event(kind, 0),
            MAX_BODY_BYTES).unwrap();
        let bytes = MAX_BODY_BYTES - prefix.len() - header + excess;
        let error = collector.accept(event(kind, bytes)).unwrap_err();
        prop_assert_eq!(error.code.as_str(), "body_limit");
        let completed = collector.finish();
        prop_assert_eq!(completed.message.text, prefix);
        prop_assert!(completed.message.content.is_empty());
        prop_assert!(completed.message.calls.is_empty());
        prop_assert!(completed.message.replay.is_none());
    }
    #[test]
    fn measurement_counts_map_keys_nodes_and_binary_without_encoding(
        key in ".{0,64}", bytes in prop::collection::vec(any::<u8>(), 0..256),
    ) {
        // 内容块结构与 Map/List/Bytes 三个节点均计入预算。
        let expected = 1 + 1 + key.len() + 1 + 1 + bytes.len();
        let event = ModelEvent::Content(ContentBlock::Data(Data::Map(
            BTreeMap::from([(key, Data::List(vec![Data::Bytes(bytes)]))]),
        )));
        prop_assert_eq!(crate::payload_budget::measure(&event, expected)
            .unwrap(), expected);
        prop_assert!(crate::payload_budget::measure(&event, expected - 1)
            .is_err());
    }
}
#[test]
fn absolute_usage_replacement_releases_previous_snapshot_budget() {
    let collector = Collector::default();
    let usage = Usage {
        input: 10,
        output: 10,
        cache_read: Some(1),
        cache_write: Some(1),
        reasoning: Some(1),
    };
    let bytes = crate::payload_budget::measure(
        &ModelEvent::Usage(usage.clone()),
        MAX_BODY_BYTES,
    )
    .unwrap();
    collector
        .accept(ModelEvent::Delta("x".repeat(MAX_BODY_BYTES - bytes)))
        .unwrap();
    for _ in 0..8 {
        collector.accept(ModelEvent::Usage(usage.clone())).unwrap();
    }
    collector
        .accept(ModelEvent::Finish(crate::model::Finish::stop()))
        .unwrap();
    let completed = collector.finish();
    assert_eq!(completed.usage, usage);
    assert!(completed.failure.is_none());
}
