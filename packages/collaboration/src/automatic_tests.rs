//! 生成身份、角色和字面兴趣词的自动成员属性测试。
use super::*;
use crate::Id;
use proptest::prelude::*;

fn fixture(base: Id) -> State {
    let mut state = State::default();
    state
        .create(
            base,
            "自动群".into(),
            base + 1,
            vec![],
            Budget::default(),
            &Principal::User,
        )
        .unwrap();
    state
}

fn rule(role: &str, interest: &str) -> AutomaticRule {
    AutomaticRule {
        role: role.into(),
        interests: vec![interest.into()],
    }
}

fn principal(agent: Id) -> Principal {
    Principal::Agent {
        agent,
        run: agent + 100,
    }
}

fn member(agent: Id, explicit: bool, automatic: bool) -> Member {
    Member {
        agent,
        manager: false,
        explicit,
        automatic,
        interests: vec![],
    }
}

fn configured(base: Id, role: &str, interest: &str) -> State {
    let mut state = fixture(base);
    state
        .set_automatic_roles(
            base,
            0,
            vec![rule(role, interest)],
            &[(base + 2, role.into())],
            &Principal::User,
        )
        .unwrap();
    state
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(16))]

    #[test]
    fn cas_failure_preserves_serialized_state(base in 1u64..1_000_000, role in "[a-z]{1,16}", interest in "[a-z]{1,16}") {
        let mut state = fixture(base);
        let before = serde_json::to_vec(&state).unwrap();
        prop_assert_eq!(state.set_automatic_roles(base, 1, vec![rule(&role, &interest)], &[], &Principal::User), Err(Failure::Conflict { expected: 1, actual: 0 }));
        prop_assert_eq!(&serde_json::to_vec(&state).unwrap(), &before);
    }

    #[test]
    fn permission_failure_preserves_serialized_state(base in 1u64..1_000_000, role in "[a-z]{1,16}", interest in "[a-z]{1,16}") {
        let mut state = configured(base, &role, &interest);
        let before = serde_json::to_vec(&state).unwrap();
        prop_assert_eq!(state.set_automatic_roles(base, 1, vec![], &[], &principal(base + 2)), Err(Failure::PermissionDenied { group: base }));
        prop_assert_eq!(&serde_json::to_vec(&state).unwrap(), &before);
    }

    #[test]
    fn role_members_participate_without_management(base in 1u64..1_000_000, role in "[a-z]{1,16}", interest in "[a-z]{1,16}") {
        let state = configured(base, &role, &interest);
        let group = state.require_member(base, &principal(base + 2)).unwrap();
        let joined = group.members.iter().find(|m| m.agent == base + 2).unwrap();
        prop_assert!(joined.automatic && !joined.explicit && !joined.manager);
        prop_assert!(joined.interests.is_empty());
        prop_assert_eq!(state.require_manager(base, &principal(base + 2)), Err(Failure::PermissionDenied { group: base }));
    }

    #[test]
    fn explicit_managed_and_role_sources_coexist(base in 1u64..1_000_000, role in "[a-z]{1,16}", interest in "[a-z]{1,16}") {
        let mut state = configured(base, &role, &interest);
        state.update_member(base, 1, member(base + 2, true, true), &Principal::User).unwrap();
        let group = state.group(base).unwrap();
        prop_assert_eq!(group.automatic_sources.len(), 2);
        prop_assert!(group.members.iter().any(|m| m.agent == base + 2 && m.explicit && m.automatic));
        prop_assert!(group.validate_automatic().is_ok());
    }

    #[test]
    fn role_withdrawal_preserves_explicit_membership(base in 1u64..1_000_000, role in "[a-z]{1,16}", interest in "[a-z]{1,16}") {
        let mut state = configured(base, &role, &interest);
        state.update_member(base, 1, member(base + 2, true, false), &Principal::User).unwrap();
        state.sync_automatic_roles(&[]).unwrap();
        let joined = state.group(base).unwrap().members.iter().find(|m| m.agent == base + 2).unwrap();
        prop_assert!(joined.explicit && !joined.automatic && joined.effective());
    }

    #[test]
    fn role_withdrawal_preserves_managed_source(base in 1u64..1_000_000, role in "[a-z]{1,16}", interest in "[a-z]{1,16}") {
        let mut state = configured(base, &role, &interest);
        state.update_member(base, 1, member(base + 2, false, true), &Principal::User).unwrap();
        state.sync_automatic_roles(&[]).unwrap();
        prop_assert_eq!(&state.group(base).unwrap().automatic_sources, &vec![AutomaticSource::Managed { agent: base + 2 }]);
        prop_assert!(state.require_member(base, &principal(base + 2)).is_ok());
    }

    #[test]
    fn removing_managed_flag_keeps_role_source(base in 1u64..1_000_000, role in "[a-z]{1,16}", interest in "[a-z]{1,16}") {
        let mut state = configured(base, &role, &interest);
        state.update_member(base, 1, member(base + 2, false, true), &Principal::User).unwrap();
        state.update_member(base, 2, member(base + 2, false, false), &Principal::User).unwrap();
        let group = state.group(base).unwrap();
        prop_assert_eq!(group.automatic_sources.len(), 1);
        prop_assert!(group.members.iter().any(|m| m.agent == base + 2 && m.automatic));
    }

    #[test]
    fn removed_member_stays_excluded_when_another_agent_joins(base in 1u64..1_000_000, role in "[a-z]{1,16}", interest in "[a-z]{1,16}") {
        let mut state = configured(base, &role, &interest);
        state.remove_member(base, 1, base + 2, &Principal::User).unwrap();
        state.sync_automatic_roles(&[(base + 2, role.clone()), (base + 3, role)]).unwrap();
        let group = state.group(base).unwrap();
        prop_assert!(!group.members.iter().any(|m| m.agent == base + 2));
        prop_assert!(group.members.iter().any(|m| m.agent == base + 3 && m.automatic));
        prop_assert!(group.automatic_sources.iter()
            .all(|s| source_agent(s) != base + 2));
    }

    #[test]
    fn explicit_rejoin_clears_exclusion_and_restores_role(base in 1u64..1_000_000, role in "[a-z]{1,16}", interest in "[a-z]{1,16}") {
        let mut state = configured(base, &role, &interest);
        state.remove_member(base, 1, base + 2, &Principal::User).unwrap();
        state.update_member(base, 2, member(base + 2, true, false), &Principal::User).unwrap();
        state.sync_automatic_roles(&[(base + 2, role)]).unwrap();
        let group = state.group(base).unwrap();
        prop_assert!(group.automatic_exclusions.is_empty());
        prop_assert!(group.members.iter().any(|m| m.agent == base + 2 && m.explicit && m.automatic));
    }

    #[test]
    fn literal_role_interests_are_cleaned_after_source_withdrawal(base in 1u64..1_000_000, role in "[a-z]{1,16}", interest in "[a-z]{1,16}") {
        let literal = format!("{interest}.*");
        let mut state = configured(base, &role, &literal);
        state.update_member(base, 1, member(base + 2, true, false), &Principal::User).unwrap();
        prop_assert_eq!(state.recipients(base, &principal(base + 1), &literal, &[]).unwrap(), vec![base + 2]);
        prop_assert!(state.recipients(base, &principal(base + 1), &interest, &[]).unwrap().is_empty());
        state.sync_automatic_roles(&[]).unwrap();
        prop_assert!(state.recipients(base, &principal(base + 1), &literal, &[]).unwrap().is_empty());
    }

    #[test]
    fn unchanged_sync_and_rules_preserve_revision(base in 1u64..1_000_000, role in "[a-z]{1,16}", interest in "[a-z]{1,16}") {
        let mut state = configured(base, &role, &interest);
        let before = state.clone();
        prop_assert!(state.sync_automatic_roles(&[(base + 2, role.clone()), (base + 2, role.clone())]).unwrap().is_empty());
        state.set_automatic_roles(base, 1, vec![rule(&role, &interest)], &[(base + 2, role)], &Principal::User).unwrap();
        prop_assert_eq!(state, before);
    }

    #[test]
    fn duplicate_and_empty_rules_preserve_state(base in 1u64..1_000_000, role in "[a-z]{1,16}", interest in "[a-z]{1,16}") {
        let mut state = fixture(base);
        let before = state.clone();
        let duplicate = rule(&role, &interest);
        prop_assert!(state.set_automatic_roles(base, 0, vec![duplicate.clone(), duplicate], &[], &Principal::User).is_err());
        prop_assert!(state.set_automatic_roles(base, 0, vec![rule("", &interest)], &[], &Principal::User).is_err());
        prop_assert!(state.set_automatic_roles(base, 0, vec![rule(&role, "")], &[], &Principal::User).is_err());
        prop_assert_eq!(state, before);
    }

    #[test]
    fn role_names_match_exactly(base in 1u64..1_000_000, role in "[a-z]{1,16}", interest in "[a-z]{1,16}") {
        let mut state = fixture(base);
        state.set_automatic_roles(base, 0, vec![rule(&role, &interest)], &[(base + 2, role.to_uppercase())], &Principal::User).unwrap();
        prop_assert_eq!(state.group(base).unwrap().members.len(), 1);
        prop_assert_eq!(state.sync_automatic_roles(&[(base + 2, role)]).unwrap(), vec![base]);
        prop_assert_eq!(state.group(base).unwrap().revision, 2);
    }

    #[test]
    fn legacy_automatic_is_migrated_only_to_managed(base in 1u64..1_000_000, role in "[a-z]{1,16}", interest in "[a-z]{1,16}") {
        let mut state = fixture(base);
        state.groups[0].members.push(member(base + 2, false, true));
        state.set_automatic_roles(base, 0, vec![rule(&role, &interest)], &[], &Principal::User).unwrap();
        prop_assert_eq!(&state.group(base).unwrap().automatic_sources, &vec![AutomaticSource::Managed { agent: base + 2 }]);
        prop_assert!(state.sync_automatic_roles(&[]).unwrap().is_empty());
        let mut encoded = serde_json::to_value(fixture(base)).unwrap();
        let group = encoded["groups"][0].as_object_mut().unwrap();
        for key in ["automatic_rules", "automatic_sources", "automatic_exclusions"] { group.remove(key); }
        prop_assert_eq!(serde_json::from_value::<State>(encoded).unwrap(), fixture(base));
    }

    #[test]
    fn later_overflow_rolls_back_all_group_candidates(base in 1u64..1_000_000, role in "[a-z]{1,16}", interest in "[a-z]{1,16}") {
        let mut state = configured(base, &role, &interest);
        let mut second = state.groups[0].clone();
        second.id = base + 50;
        second.revision = u64::MAX;
        state.groups.push(second);
        let before = serde_json::to_vec(&state).unwrap();
        prop_assert!(state.sync_automatic_roles(&[]).is_err());
        prop_assert_eq!(&serde_json::to_vec(&state).unwrap(), &before);
        prop_assert!(state.set_automatic_roles(base + 50, u64::MAX, vec![], &[], &Principal::User).is_err());
        prop_assert_eq!(&serde_json::to_vec(&state).unwrap(), &before);
    }

    #[test]
    fn source_validation_and_later_invalid_group_are_atomic(base in 1u64..1_000_000, role in "[a-z]{1,16}", interest in "[a-z]{1,16}") {
        let mut state = configured(base, &role, &interest);
        let mut duplicate = state.groups[0].clone();
        duplicate.automatic_sources.push(duplicate.automatic_sources[0].clone());
        prop_assert!(duplicate.validate_automatic().is_err());
        duplicate.automatic_sources.pop();
        duplicate.automatic_exclusions.push(base + 2);
        prop_assert!(duplicate.validate_automatic().is_err());
        duplicate.automatic_exclusions.clear();
        duplicate.members.retain(|m| m.agent != base + 2);
        prop_assert!(duplicate.validate_automatic().is_err());
        duplicate.id = base + 50;
        state.groups.push(duplicate);
        let before = state.clone();
        prop_assert!(state.sync_automatic_roles(&[]).is_err());
        prop_assert_eq!(state, before);
    }
}
