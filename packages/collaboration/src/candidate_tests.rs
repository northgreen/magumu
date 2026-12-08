//! 局部读集、增量合并与宿主效果之间的属性回归。
use crate::*;
use proptest::prelude::*;

pub(crate) fn fixture(
    base: Id,
    text: String,
) -> (State, RecipientInput, GroupMessage) {
    let mut state = State::default();
    state
        .create(
            base,
            text.clone(),
            base + 1,
            vec![base + 2],
            Budget::default(),
            &Principal::User,
        )
        .unwrap();
    let owner = RecipientInput {
        agent: base + 2,
        session: base + 3,
        input: base + 4,
        enabled: true,
        active: false,
        pending: 0,
    };
    let message = GroupMessage {
        id: base + 5,
        group: base,
        author: Principal::User,
        text,
        blocks: vec![],
        reply_to: None,
        root: base + 5,
        hops: 0,
        deliveries: deliveries(std::slice::from_ref(&owner)),
        created_ms: base,
    };
    (state, owner, message)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(16))]

    #[test]
    fn post_is_pure_and_duplicate_apply_has_zero_effects(
        base in 1u64..1_000_000, text in "[a-z]{1,16}",
    ) {
        let (mut state, owner, message) = fixture(base, text);
        let before = state.clone();
        let candidate = post(&state, message.clone(), &[owner]).unwrap();
        prop_assert_eq!(&state, &before);
        prop_assert!(candidate.is_current(&state));
        let duplicate = candidate.clone();
        let effects = candidate.apply_to(&mut state).unwrap();
        prop_assert_eq!(&state.messages, &vec![message]);
        prop_assert_eq!(effects.len(), 1);
        let committed = state.clone();
        prop_assert!(duplicate.apply_to(&mut state).is_err());
        prop_assert_eq!(state, committed);
    }

    #[test]
    fn queue_limit_rejects_candidate_without_mutation(
        base in 1u64..1_000_000, text in "[a-z]{1,16}",
    ) {
        let (state, mut owner, message) = fixture(base, text);
        owner.active = true;
        owner.pending = 128;
        let before = state.clone();
        prop_assert!(matches!(post(&state, message, &[owner]),
            Err(DecisionError::InvalidTransition(_))));
        prop_assert_eq!(state, before);
    }

    #[test]
    fn retry_preserves_identity_and_ack_requires_real_session(
        base in 1u64..1_000_000, text in "[a-z]{1,16}",
    ) {
        let (mut state, owner, message) = fixture(base, text);
        state.insert_post(message.clone()).unwrap();
        let before = state.clone();
        let repeat = retry(&state, &Principal::User, base, message.id,
            &owner, true).unwrap();
        prop_assert!(repeat.apply_to(&mut state).unwrap().is_empty());
        prop_assert_eq!(&state, &before);
        inserted(&state, owner.session, owner.input, 0)
            .apply_to(&mut state).unwrap();
        let principal = Principal::Agent {
            agent: owner.agent, run: base + 6,
        };
        prop_assert!(matches!(acknowledgement(&state, &principal,
            base, message.id, Some(owner.agent), Some(owner.session + 1)),
            Err(DecisionError::InvalidTransition(_))));
        let accepted = acknowledgement(&state, &principal, base,
            message.id, Some(owner.agent), Some(owner.session)).unwrap();
        accepted.apply_to(&mut state).unwrap();
        prop_assert_eq!(&state.messages[0].deliveries[0].state,
            &DeliveryState::Processed { run: base + 6 });
    }

    #[test]
    fn removal_returns_withdrawal_before_run_reconciliation(
        base in 1u64..1_000_000, text in "[a-z]{1,16}",
    ) {
        let (mut state, owner, message) = fixture(base, text);
        state.insert_post(message).unwrap();
        state.remove_member(base, 0, owner.agent, &Principal::User).unwrap();
        let candidate = members_changed(&state, base);
        prop_assert!(matches!(state.messages[0].deliveries[0].state,
            DeliveryState::Queued));
        let effects = candidate.apply_to(&mut state).unwrap();
        prop_assert_eq!(effects, vec![
            DeliveryEffect::Withdraw { agent: owner.agent, input: owner.input },
            DeliveryEffect::ReconcileRuns { group: base },
        ]);
        prop_assert_eq!(&state.messages[0].deliveries[0].state,
            &DeliveryState::Blocked { reason: DeliveryBlock::Removed });
    }

    #[test]
    fn unrelated_group_changes_survive_merge(
        base in 1u64..1_000_000, text in "[a-z]{1,16}",
    ) {
        let (mut state, owner, message) = fixture(base, text.clone());
        let candidate = post(&state, message, &[owner]).unwrap();
        state.create(base + 10, text, base + 11, vec![],
            Budget::default(), &Principal::User).unwrap();
        state.pause(base + 10, 0, true, &Principal::User).unwrap();
        let unrelated = state.groups[1].clone();
        prop_assert!(candidate.is_current(&state));
        candidate.apply_to(&mut state).unwrap();
        prop_assert_eq!(&state.groups[1], &unrelated);
        prop_assert_eq!(state.messages.len(), 1);
    }

    #[test]
    fn relevant_group_change_rejects_without_mutation(
        base in 1u64..1_000_000, text in "[a-z]{1,16}",
    ) {
        let (mut state, owner, message) = fixture(base, text);
        let candidate = post(&state, message, &[owner]).unwrap();
        state.pause(base, 0, true, &Principal::User).unwrap();
        let before = state.clone();
        prop_assert!(!candidate.is_current(&state));
        prop_assert!(candidate.apply_to(&mut state).is_err());
        prop_assert_eq!(state, before);
    }

    #[test]
    fn late_root_deliveries_reject_budget_candidate(
        base in 1u64..1_000_000, text in "[a-z]{1,16}",
    ) {
        let (mut state, owner, root) = fixture(base, text);
        state.insert_post(root.clone()).unwrap();
        let mut child = root.clone();
        child.id += 10;
        child.hops = 1;
        let candidate = post(&state, child, &[owner]).unwrap();
        state.messages[0].deliveries.push(Delivery {
            agent: base + 20, session: base + 21, input: base + 22,
            state: DeliveryState::Queued,
        });
        let before = state.clone();
        prop_assert!(candidate.apply_to(&mut state).is_err());
        prop_assert_eq!(state, before);
    }

    #[test]
    fn changed_delivery_and_origin_reject_insert_atomically(
        base in 1u64..1_000_000, text in "[a-z]{1,16}",
    ) {
        let (mut state, owner, message) = fixture(base, text);
        state.insert_post(message).unwrap();
        let candidate = inserted(&state, owner.session, owner.input, 0);
        state.origins.push(Origin {
            session: owner.session, ordinal: 0,
            group: base + 20, message: base + 21,
        });
        let before = state.clone();
        prop_assert!(candidate.apply_to(&mut state).is_err());
        prop_assert_eq!(&state, &before);
        let candidate = inserted(&state, owner.session, owner.input, 1);
        state.messages[0].deliveries[0].session += 1;
        let before = state.clone();
        prop_assert!(candidate.apply_to(&mut state).is_err());
        prop_assert_eq!(state, before);
    }
}
