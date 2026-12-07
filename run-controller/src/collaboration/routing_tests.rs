//! 生成身份与正文，核对显式路由、原子提交及恢复约束。
use super::*;
use crate::{ContentBlock, Id};
use proptest::prelude::*;

fn source(base: Id) -> Principal {
    Principal::Agent {
        agent: base + 1,
        run: base + 20,
    }
}

fn delivery(base: Id, offset: Id) -> Delivery {
    Delivery {
        agent: base + offset,
        session: base + 30 + offset,
        input: base + 40 + offset,
        state: DeliveryState::Queued,
    }
}

fn fixture(base: Id, prefix: &str, budget: Budget) -> State {
    let mut state = State::default();
    state
        .create(
            base,
            prefix.into(),
            base + 1,
            vec![base + 2, base + 3],
            budget,
            &Principal::User,
        )
        .unwrap();
    state
        .insert_post(GroupMessage {
            id: base + 10,
            group: base,
            author: Principal::User,
            text: format!("{prefix} 原文 {base}"),
            blocks: vec![ContentBlock::Text {
                text: format!("{prefix} 附件 {base}"),
            }],
            reply_to: None,
            root: base + 10,
            hops: 0,
            deliveries: vec![delivery(base, 1)],
            created_ms: base + 50,
        })
        .unwrap();
    state
}

fn bytes(state: &State) -> Vec<u8> {
    serde_json::to_vec(state).unwrap()
}

fn mentions(base: Id, offset: Id) -> Vec<Mention> {
    vec![Mention::Agent {
        agent: base + offset,
    }]
}

fn decision(state: &State, base: Id, recipients: Vec<Id>) -> RoutingDecision {
    RoutingDecision {
        group: base,
        message: base + 10,
        source: source(base),
        revision: state.group(base).unwrap().revision,
        routing_revision: state
            .routes
            .iter()
            .filter(|r| r.message == base + 10)
            .count() as u64,
        recipients,
        created_ms: base + 51,
    }
}

fn accept_b(state: &mut State, base: Id) {
    let record = decision(state, base, vec![base + 2]);
    state.commit_route(record, vec![delivery(base, 2)]).unwrap();
    state.validate_routes().unwrap();
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(16))]

    #[test]
    fn manager_member_cannot_route(base in 1u64..1_000_000, prefix in "[a-z]{1,16}") {
        let mut state = fixture(base, &prefix, Budget::default());
        let mut member = state.group(base).unwrap().members.iter()
            .find(|m| m.agent == base + 2).unwrap().clone();
        member.manager = true;
        state.update_member(base, 0, member, &Principal::User).unwrap();
        let caller = Principal::Agent { agent: base + 2, run: base + 21 };
        state.require_manager(base, &caller).unwrap();
        let before = bytes(&state);
        prop_assert_eq!(state.route_recipients(base, base + 10, 1, 0,
            &mentions(base, 3), &caller), Err(Failure::PermissionDenied { group: base }));
        let mut record = decision(&state, base, vec![base + 3]);
        record.source = caller;
        prop_assert_eq!(state.commit_route(record, vec![delivery(base, 3)]),
            Err(Failure::PermissionDenied { group: base }));
        prop_assert_eq!(bytes(&state), before);
    }

    #[test]
    fn stale_revisions_preserve_bytes(base in 1u64..1_000_000, prefix in "[a-z]{1,16}") {
        let mut state = fixture(base, &prefix, Budget::default());
        state.set_member_group(base, 0, prefix, vec![base + 2], &source(base)).unwrap();
        let before = bytes(&state);
        for (revision, routing_revision, expected, actual) in [(0, 0, 0, 1), (1, 1, 1, 0)] {
            prop_assert_eq!(state.route_recipients(base, base + 10, revision,
                routing_revision, &mentions(base, 2), &source(base)),
                Err(Failure::Conflict { expected, actual }));
            let mut record = decision(&state, base, vec![base + 2]);
            record.revision = revision;
            record.routing_revision = routing_revision;
            prop_assert_eq!(state.commit_route(record, vec![delivery(base, 2)]),
                Err(Failure::Conflict { expected, actual }));
            prop_assert_eq!(bytes(&state), before.clone());
        }
    }

    #[test]
    fn empty_mentions_never_broadcast(base in 1u64..1_000_000, prefix in "[a-z]{1,16}") {
        let state = fixture(base, &prefix, Budget::default());
        let before = bytes(&state);
        prop_assert!(matches!(state.route_recipients(base, base + 10, 0, 0,
            &[], &source(base)), Err(Failure::Invalid { message }) if !message.is_empty()),
            "空提及须返回明确非法参数错误");
        let action = Action::Route { group: base, message: base + 10,
            revision: 0, routing_revision: 0, mentions: mentions(base, 2) };
        let mut payload = serde_json::to_value(&action).unwrap();
        let fields = payload["value"].as_object().unwrap();
        prop_assert_eq!(fields.len(), 5);
        prop_assert!(fields.contains_key("mentions"));
        prop_assert!(!fields.contains_key("principal"));
        prop_assert_eq!(serde_json::from_value::<Action>(payload.clone()).unwrap(), action);
        payload["value"]["principal"] = serde_json::to_value(source(base)).unwrap();
        prop_assert!(serde_json::from_value::<Action>(payload).is_err());
        prop_assert_eq!(bytes(&state), before);
    }

    #[test]
    fn named_and_explicit_targets_expand_stably(base in 1u64..1_000_000, prefix in "[a-z]{1,16}") {
        let mut state = fixture(base, &prefix, Budget::default());
        state.set_member_group(base, 0, prefix.clone(),
            vec![base + 3, base + 2, base + 3], &source(base)).unwrap();
        let targets = vec![Mention::MemberGroup { name: prefix },
            Mention::Agent { agent: base + 2 }, Mention::Agent { agent: base + 3 },
            Mention::Agent { agent: base + 2 }];
        let before = bytes(&state);
        for _ in 0..2 {
            prop_assert_eq!(state.route_recipients(base, base + 10, 1, 0,
                &targets, &source(base)).unwrap(), vec![base + 2, base + 3]);
        }
        prop_assert_eq!(bytes(&state), before);
    }

    #[test]
    fn append_preserves_original_and_real_source(base in 1u64..1_000_000, prefix in "[a-z]{1,16}") {
        let initial = fixture(base, &prefix, Budget::default());
        for caller in [source(base), Principal::User] {
            let mut state = initial.clone();
            let original = serde_json::to_vec(&state.messages[0]).unwrap();
            let targets = state.route_recipients(base, base + 10, 0, 0,
                &mentions(base, 2), &caller).unwrap();
            prop_assert_eq!(&targets, &vec![base + 2]);
            let mut record = decision(&state, base, targets);
            record.source = caller.clone();
            state.commit_route(record.clone(), vec![delivery(base, 2)]).unwrap();
            prop_assert_eq!(state.messages.len(), 1);
            prop_assert_eq!(&state.routes, &vec![record]);
            prop_assert_eq!(&state.routes[0].source, &caller);
            prop_assert_eq!(&state.messages[0].deliveries,
                &vec![delivery(base, 1), delivery(base, 2)]);
            let mut restored = state.messages[0].clone();
            restored.deliveries.truncate(1);
            prop_assert_eq!(serde_json::to_vec(&restored).unwrap(), original);
            prop_assert_eq!(state.group(base).unwrap().revision, 0);
            state.validate_routes().unwrap();
        }
    }

    #[test]
    fn replay_is_empty_and_byte_identical(base in 1u64..1_000_000, prefix in "[a-z]{1,16}") {
        let mut state = fixture(base, &prefix, Budget::default());
        let payload = mentions(base, 2);
        prop_assert_eq!(state.route_recipients(base, base + 10, 0, 0,
            &payload, &source(base)).unwrap(), vec![base + 2]);
        accept_b(&mut state, base);
        let before = bytes(&state);
        prop_assert_eq!(state.route_recipients(base, base + 10, 0, 0,
            &payload, &source(base)).unwrap(), Vec::<Id>::new());
        prop_assert_eq!(bytes(&state), before);
    }

    #[test]
    fn old_message_revision_rejects_changed_selection(base in 1u64..1_000_000, prefix in "[a-z]{1,16}") {
        let mut state = fixture(base, &prefix, Budget::default());
        accept_b(&mut state, base);
        let before = bytes(&state);
        prop_assert_eq!(state.group(base).unwrap().revision, 0);
        prop_assert_eq!(state.route_recipients(base, base + 10, 0, 0,
            &mentions(base, 3), &source(base)), Err(Failure::Conflict { expected: 0, actual: 1 }));
        prop_assert_eq!(state.route_recipients(base, base + 10, 0, 1,
            &mentions(base, 3), &source(base)).unwrap(), vec![base + 3]);
        prop_assert_eq!(bytes(&state), before);
    }

    #[test]
    fn exhausted_budget_rejects_next_target_atomically(base in 1u64..1_000_000, prefix in "[a-z]{1,16}") {
        let mut state = fixture(base, &prefix, Budget { max_hops: 8, max_deliveries: 2 });
        accept_b(&mut state, base);
        prop_assert_eq!(state.messages[0].deliveries.len(), 2);
        let before = bytes(&state);
        prop_assert_eq!(state.route_recipients(base, base + 10, 0, 1,
            &mentions(base, 3), &source(base)), Err(Failure::BudgetExceeded { root: base + 10 }));
        let record = decision(&state, base, vec![base + 3]);
        prop_assert_eq!(state.commit_route(record, vec![delivery(base, 3)]),
            Err(Failure::BudgetExceeded { root: base + 10 }));
        prop_assert_eq!(bytes(&state), before);
    }

    #[test]
    fn commit_rejects_mismatches_and_duplicates(base in 1u64..1_000_000, prefix in "[a-z]{1,16}") {
        let mut state = fixture(base, &prefix, Budget::default());
        let before = bytes(&state);
        for (targets, deliveries) in [
            (vec![base + 3], vec![delivery(base, 2)]),
            (vec![base + 2, base + 2], vec![delivery(base, 2)]),
            (vec![base + 2], vec![delivery(base, 2), delivery(base, 2)]),
        ] {
            let record = decision(&state, base, targets);
            prop_assert!(matches!(state.commit_route(record, deliveries),
                Err(Failure::Invalid { message }) if !message.is_empty()), "投递应被拒绝");
            prop_assert_eq!(bytes(&state), before.clone());
        }
    }

    #[test]
    fn recovery_rejects_cross_group_reference(base in 1u64..1_000_000, prefix in "[a-z]{1,16}") {
        let mut state = fixture(base, &prefix, Budget::default());
        accept_b(&mut state, base);
        state.create(base + 60, format!("{prefix}-other"), base + 1,
            vec![base + 2, base + 3], Budget::default(), &Principal::User).unwrap();
        state.routes[0].group = base + 60;
        let before = bytes(&state);
        prop_assert_eq!(state.validate_routes(),
            Err(Failure::UnknownMessage { message: base + 10 }));
        prop_assert_eq!(bytes(&state), before);
    }

    #[test]
    fn recovery_rejects_duplicate_or_missing_receipts(base in 1u64..1_000_000, prefix in "[a-z]{1,16}") {
        let mut valid = fixture(base, &prefix, Budget::default());
        accept_b(&mut valid, base);
        for mode in 0..3 {
            let mut state = valid.clone();
            match mode {
                0 => state.routes[0].recipients.push(base + 2),
                1 => {
                    let mut duplicate = state.routes[0].clone();
                    duplicate.routing_revision = 1;
                    state.routes.push(duplicate);
                }
                _ => { state.messages[0].deliveries.pop(); }
            }
            let before = bytes(&state);
            prop_assert!(matches!(state.validate_routes(),
                Err(Failure::Invalid { message }) if !message.is_empty()), "恢复应拒绝坏回执");
            prop_assert_eq!(bytes(&state), before);
        }
    }

    #[test]
    fn recovery_checks_continuity_and_coordinator(base in 1u64..1_000_000, prefix in "[a-z]{1,16}") {
        let mut valid = fixture(base, &prefix, Budget::default());
        accept_b(&mut valid, base);
        let record = decision(&valid, base, vec![base + 3]);
        prop_assert_eq!(record.routing_revision, 1);
        valid.commit_route(record, vec![delivery(base, 3)]).unwrap();
        valid.validate_routes().unwrap();
        for index in 0..2 {
            let mut state = valid.clone();
            state.routes[index].routing_revision += 1;
            let before = bytes(&state);
            prop_assert!(matches!(state.validate_routes(),
                Err(Failure::Invalid { message }) if !message.is_empty()), "修订须从零连续");
            prop_assert_eq!(bytes(&state), before);
        }
        let mut state = valid;
        state.routes[0].source = Principal::Agent { agent: base + 2, run: base + 21 };
        let before = bytes(&state);
        prop_assert_eq!(state.validate_routes(), Err(Failure::PermissionDenied { group: base }));
        prop_assert_eq!(bytes(&state), before);
    }
}
