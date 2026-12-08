//! 内存授权索引比较完整来源身份，避免序列化键带来的临时分配。
use magumu_knowledge::{ProjectIdentity, SourceRef};
use proptest::prelude::*;
use std::collections::BTreeSet;

fn text() -> impl Strategy<Value = String> {
    ".{0,16}"
}

fn source() -> impl Strategy<Value = SourceRef> {
    (
        text(),
        text(),
        text(),
        text(),
        proptest::option::of(text()),
        proptest::option::of(text()),
        any::<u64>(),
        text(),
    )
        .prop_map(
            |(
                repository,
                scope,
                session,
                message,
                part,
                call,
                revision,
                digest,
            )| SourceRef {
                project: ProjectIdentity { repository, scope },
                session,
                message,
                part,
                call,
                revision,
                digest,
            },
        )
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    #[test]
    fn typed_membership_matches_the_previous_complete_identity_key(
        granted in proptest::collection::vec(source(), 0..16),
        queried in source(),
    ) {
        let encoded: BTreeSet<_> = granted.iter()
            .map(|value| serde_json::to_string(value).unwrap())
            .collect();
        let typed: BTreeSet<_> = granted.into_iter().collect();
        prop_assert_eq!(
            typed.contains(&queried),
            encoded.contains(&serde_json::to_string(&queried).unwrap()),
        );
        for value in &typed {
            prop_assert!(encoded.contains(&serde_json::to_string(value).unwrap()));
        }
    }

    #[test]
    fn every_identity_field_participates_in_ordering(original in source()) {
        let change = |field: usize| {
            let mut value = original.clone();
            match field {
                0 => value.project.repository.push('a'),
                1 => value.project.scope.push('a'),
                2 => value.session.push('a'),
                3 => value.message.push('a'),
                4 => value.part = Some(format!("{}a", value.part.unwrap_or_default())),
                5 => value.call = Some(format!("{}a", value.call.unwrap_or_default())),
                6 => value.revision = value.revision.wrapping_add(1),
                7 => value.digest.push('a'),
                _ => unreachable!(),
            }
            value
        };
        let allowed = BTreeSet::from([original.clone()]);
        for field in 0..8 {
            let changed = change(field);
            prop_assert_ne!(original.cmp(&changed), std::cmp::Ordering::Equal);
            prop_assert!(!allowed.contains(&changed));
        }
    }
}
