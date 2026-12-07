//! 选择语法与稳定身份的不变量；权限和提交仍由实际 ctx 调用回归覆盖。
use super::*;
use proptest::prelude::*;
use serde_json::json;
use std::collections::BTreeSet;

fn session(texts: &[String], base: u64, gap: u64) -> Session {
    let mut session = Session {
        id: 1,
        messages: texts
            .iter()
            .map(|text| Message::text("user", text))
            .collect(),
        summaries: vec![],
        context_tokens: 0,
        context_revision: 0,
        recovery: RecoveryState::default(),
    };
    synchronize(&mut session).unwrap();
    // 稳定ID允许间隙，与正文在数组中的位置保持独立。
    for (index, entry) in session.recovery.sources.iter_mut().enumerate() {
        entry.reference.message = base + index as u64 * gap;
    }
    session.recovery.next_message = base + texts.len() as u64 * gap;
    session
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    #[test]
    fn drop_ranges_match_independent_set_union(
        groups in proptest::collection::vec((1u64..2000, 0u64..6), 1..16),
    ) {
        let mut expected = BTreeSet::new();
        let mut parts = Vec::new();
        for (start, length) in groups {
            let end = start + length;
            expected.extend(start..=end);
            parts.push(format!(" {start} - {end} "));
        }
        let input = json!(parts.join(","));
        let actual = parse_drop(&input);
        if expected.len() > 50 {
            prop_assert!(matches!(actual, Err(Error::InvalidArguments(_))));
        } else {
            prop_assert_eq!(actual.unwrap(), expected.into_iter().collect::<Vec<_>>());
        }
    }

    #[test]
    fn positive_drop_ids_preserve_the_full_integer_domain(id in any::<u64>()) {
        let actual = parse_drop(&json!(id.to_string()));
        if id == 0 {
            prop_assert!(matches!(actual, Err(Error::InvalidArguments(_))));
        } else {
            prop_assert_eq!(actual.unwrap(), vec![id]);
        }
    }

    #[test]
    fn ranges_follow_source_order_and_never_accept_ordinals(
        texts in proptest::collection::vec(".{0,32}", 1..9),
        base in 1000u64..1_000_000,
        gap in 2u64..50,
        first in any::<usize>(),
        last in any::<usize>(),
    ) {
        let session = session(&texts, base, gap);
        let a = first % texts.len();
        let b = last % texts.len();
        let (first, last) = (a.min(b), a.max(b));
        let start = base + first as u64 * gap;
        let end = base + last as u64 * gap;
        let before = serde_json::to_value(&session).unwrap();
        let result = Selection::parse(&session, &json!({
            "start": start, "end": end, "part": "content",
        })).unwrap();
        let actual: Vec<_> = result.sources.iter().map(|source| source.message).collect();
        let expected: Vec<_> = (first..=last).map(|index| base + index as u64 * gap).collect();
        prop_assert_eq!(actual, expected);
        let ordinal = json!({"message": first + 1});
        prop_assert!(Selection::parse(&session, &ordinal).is_err());
        prop_assert_eq!(serde_json::to_value(&session).unwrap(), before);
    }
}
