//! 群名修订、实时管理资格与失败原子性。
use crate::*;
use proptest::prelude::*;

fn fixture(base: Id, revision: u64) -> State {
    let mut state = State::default();
    state
        .create(
            base,
            "原群".into(),
            base + 1,
            vec![base + 2],
            Budget::default(),
            &Principal::User,
        )
        .unwrap();
    state.groups[0].revision = revision;
    state
}

fn principal(agent: Id) -> Principal {
    Principal::Agent {
        agent,
        run: agent + 100,
    }
}

fn bytes(state: &State) -> Vec<u8> {
    serde_json::to_vec(state).unwrap()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(20))]

    #[test]
    fn authorized_rename_only_changes_name_and_revision(
        base in 1u64..1_000_000, revision in 0u64..u64::MAX,
        name in "[a-z中]{1,128}",
    ) {
        let initial = fixture(base, revision);
        for caller in [Principal::User, principal(base + 1)] {
            let mut state = initial.clone();
            let mut expected = initial.clone();
            expected.groups[0].name = name.clone();
            expected.groups[0].revision += 1;
            state.rename(base, revision, name.clone(), &caller).unwrap();
            prop_assert_eq!(&state, &expected);
            prop_assert_eq!(state.group(base).unwrap().id, base);
            prop_assert_eq!(&state.group(base).unwrap().name, &name);
        }
    }

    #[test]
    fn stale_revision_preserves_all_bytes(
        base in 1u64..1_000_000, revision in 1u64..u64::MAX,
        name in "[a-z]{1,128}",
    ) {
        let mut state = fixture(base, revision);
        let before = bytes(&state);
        prop_assert_eq!(state.rename(base, revision - 1, name, &Principal::User),
            Err(Failure::Conflict { expected: revision - 1, actual: revision }));
        prop_assert_eq!(bytes(&state), before);
    }

    #[test]
    fn ordinary_member_and_outsider_are_denied_without_changes(
        base in 1u64..1_000_000, name in "[a-z]{1,128}",
    ) {
        let mut state = fixture(base, 0);
        let before = bytes(&state);
        for agent in [base + 2, base + 3] {
            prop_assert_eq!(state.rename(base, 0, name.clone(), &principal(agent)),
                Err(Failure::PermissionDenied { group: base }));
            prop_assert_eq!(bytes(&state), before.clone());
        }
    }

    #[test]
    fn management_is_rechecked_after_revocation(
        base in 1u64..1_000_000, name in "[a-z]{1,128}",
    ) {
        let mut state = fixture(base, 0);
        let mut member = state.groups[0].members[0].clone();
        member.agent = base + 2;
        member.manager = true;
        state.update_member(base, 0, member.clone(), &Principal::User).unwrap();
        state.rename(base, 1, name.clone(), &principal(base + 2)).unwrap();
        member.manager = false;
        state.update_member(base, 2, member, &Principal::User).unwrap();
        let before = bytes(&state);
        prop_assert_eq!(state.rename(base, 3, name, &principal(base + 2)),
            Err(Failure::PermissionDenied { group: base }));
        prop_assert_eq!(bytes(&state), before);
    }

    #[test]
    fn invalid_name_uses_create_constraints_and_preserves_bytes(
        base in 1u64..1_000_000, length in 129usize..512,
        control in prop_oneof![Just('\n'), Just('\0'), Just('\t')],
    ) {
        for name in [String::new(), "中".repeat(length), format!("群{control}名")] {
            let mut state = fixture(base, 0);
            let before = bytes(&state);
            let mut created = State::default();
            let create_error = created.create(base, name.clone(), base + 1,
                vec![], Budget::default(), &Principal::User).unwrap_err();
            prop_assert_eq!(state.rename(base, 0, name, &Principal::User),
                Err(create_error));
            prop_assert_eq!(bytes(&state), before);
        }
    }

    #[test]
    fn overflow_preserves_bytes(base in 1u64..1_000_000, name in "[a-z]{1,128}") {
        let mut state = fixture(base, u64::MAX);
        let before = bytes(&state);
        prop_assert!(matches!(state.rename(base, u64::MAX, name, &Principal::User),
            Err(Failure::Invalid { .. })), "名称修订溢出须拒绝");
        prop_assert_eq!(bytes(&state), before);
    }
}
