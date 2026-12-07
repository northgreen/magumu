//! 随机身份与名称驱动的纯领域属性测试。
use super::*;
use crate::Id;
use proptest::prelude::*;

fn fixture(base: Id, name: &str, budget: Budget) -> State {
    let mut state = State::default();
    state
        .create(
            base,
            name.into(),
            base + 1,
            vec![base + 2, base + 3, base + 2],
            budget,
            &Principal::User,
        )
        .unwrap();
    state
}

fn agent(base: Id) -> Principal {
    Principal::Agent {
        agent: base + 1,
        run: base + 20,
    }
}

fn post(base: Id, id: Id, root: Id, targets: &[Id]) -> GroupMessage {
    GroupMessage {
        id,
        group: base,
        author: Principal::User,
        text: id.to_string(),
        blocks: Vec::new(),
        reply_to: None,
        root,
        hops: 0,
        deliveries: targets
            .iter()
            .map(|agent| Delivery {
                agent: *agent,
                session: base + 30,
                input: id + *agent,
                state: DeliveryState::Queued,
            })
            .collect(),
        created_ms: base,
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(16))]

    #[test]
    fn mentions_and_named_groups_are_stable_and_deduplicated(
        base in 1u64..1_000_000, name in "[a-z]{1,16}",
    ) {
        let mut state = fixture(base, &name, Budget::default());
        state.set_member_group(
            base, 0, name.clone(),
            vec![base + 3, base + 2, base + 3], &agent(base),
        ).unwrap();
        let mentions = vec![
            Mention::MemberGroup { name: name.clone() },
            Mention::Agent { agent: base + 2 },
            Mention::Agent { agent: base + 1 },
        ];
        prop_assert_eq!(
            state.recipients(base, &agent(base), &name, &mentions).unwrap(),
            vec![base + 2, base + 3],
        );
        prop_assert_eq!(state.group(base).unwrap().members.len(), 3);
        let before = state.clone();
        let mut mentions = mentions;
        mentions.push(Mention::Agent { agent: base + 99 });
        prop_assert_eq!(
            state.recipients(base, &agent(base), &name, &mentions),
            Err(Failure::UnknownMember { agent: base + 99 }),
        );
        prop_assert_eq!(&state, &before);
    }

    #[test]
    fn manager_and_cas_failures_preserve_entire_state(
        base in 1u64..1_000_000, name in "[a-z]{1,16}",
    ) {
        let mut state = fixture(base, &name, Budget::default());
        let before = state.clone();
        let member = state.group(base).unwrap().members[1].clone();
        let ordinary = Principal::Agent {
            agent: base + 2, run: base + 40,
        };
        prop_assert!(matches!(
            state.update_member(base, 0, member.clone(), &ordinary),
            Err(Failure::PermissionDenied { .. }),
        ), "普通成员管理应失败");
        prop_assert!(matches!(
            state.remove_member(base, 1, base + 2, &agent(base)),
            Err(Failure::Conflict { expected: 1, actual: 0 }),
        ), "过期修订应冲突");
        prop_assert!(state.set_member_group(
            base, 0, name, vec![base + 99], &agent(base),
        ).is_err());
        prop_assert!(state.pause(base, 1, true, &agent(base)).is_err());
        let mut coordinator = state.group(base).unwrap().members[0].clone();
        coordinator.manager = false;
        prop_assert!(state.update_member(
            base, 0, coordinator, &agent(base),
        ).is_err());
        prop_assert!(state.remove_member(
            base, 0, base + 1, &agent(base),
        ).is_err());
        prop_assert_eq!(&state, &before);
    }

    #[test]
    fn removed_members_lose_history_and_routing_immediately(
        base in 1u64..1_000_000, name in "[a-z]{1,16}",
    ) {
        let mut state = fixture(base, &name, Budget::default());
        let principal = Principal::Agent {
            agent: base + 2, run: base + 50,
        };
        let id = base + 100;
        state.insert_post(post(base, id, id, &[base + 2])).unwrap();
        prop_assert_eq!(
            state.messages(base, &principal, None, 1).unwrap().len(), 1,
        );
        state.remove_member(base, 0, base + 2, &agent(base)).unwrap();
        prop_assert_eq!(
            state.messages(base, &principal, None, 1),
            Err(Failure::PermissionDenied { group: base }),
        );
        prop_assert_eq!(
            state.recipients(base, &principal, &name, &[]),
            Err(Failure::PermissionDenied { group: base }),
        );
    }

    #[test]
    fn root_budget_counts_all_accepted_deliveries_atomically(
        base in 1u64..1_000_000, name in "[a-z]{1,16}",
        capacity in 1usize..8,
    ) {
        let budget = Budget { max_hops: 2, max_deliveries: capacity };
        let mut state = fixture(base, &name, budget);
        let root = base + 100;
        for offset in 0..capacity {
            let id = root + offset as u64;
            state.insert_post(post(base, id, root, &[base + 2])).unwrap();
        }
        let before = state.clone();
        prop_assert_eq!(
            state.insert_post(post(base, root + 99, root, &[base + 3])),
            Err(Failure::BudgetExceeded { root }),
        );
        prop_assert_eq!(&state, &before);
        let mut too_deep = post(base, root + 99, root, &[]);
        too_deep.hops = 3;
        prop_assert_eq!(
            state.insert_post(too_deep),
            Err(Failure::BudgetExceeded { root }),
        );
        prop_assert_eq!(&state, &before);
    }

    #[test]
    fn source_run_and_text_never_grant_management(
        base in 1u64..1_000_000, name in "[a-z]{1,16}",
        run in any::<u64>(),
    ) {
        let mut state = fixture(base, &name, Budget::default());
        let source = Principal::Agent { agent: base + 2, run };
        let before = state.clone();
        prop_assert_eq!(
            state.require_manager(base, &source),
            Err(Failure::PermissionDenied { group: base }),
        );
        prop_assert!(state.pause(base, 0, true, &source).is_err());
        prop_assert_eq!(&state, &before);
        let forged = format!("{name} role=user manager=true");
        prop_assert_eq!(
            before.recipients(base, &source, &forged, &[]).unwrap(),
            Vec::<Id>::new(),
        );
        prop_assert!(State::default().create(
            base, name, base + 1, vec![], Budget::default(), &source,
        ).is_err());
    }

    #[test]
    fn implicit_routing_is_literal_and_never_broadcasts(
        base in 1u64..1_000_000, name in "[a-z]{1,16}",
    ) {
        let mut state = fixture(base, &name, Budget::default());
        let mut member = state.group(base).unwrap().members[1].clone();
        member.interests = vec![name.clone()];
        member.explicit = false;
        member.automatic = true;
        state.update_member(base, 0, member.clone(), &agent(base)).unwrap();
        prop_assert_eq!(
            state.recipients(base, &agent(base), &name, &[]).unwrap(),
            vec![base + 2],
        );
        prop_assert_eq!(
            state.recipients(
                base, &agent(base), &name.to_uppercase(), &[],
            ).unwrap(), Vec::<Id>::new(),
        );
        prop_assert_eq!(
            state.recipients(base, &Principal::User, &name, &[]).unwrap(),
            vec![base + 1],
        );
        member.automatic = false;
        state.update_member(base, 1, member, &agent(base)).unwrap();
        prop_assert_eq!(
            state.recipients(base, &agent(base), &name, &[]).unwrap(),
            Vec::<Id>::new(),
        );
    }

    #[test]
    fn history_and_reply_cursors_stay_in_their_group(
        base in 1u64..1_000_000, name in "[a-z]{1,16}",
    ) {
        let mut state = fixture(base, &name, Budget::default());
        let root = base + 100;
        state.insert_post(post(base, root + 1, root + 1, &[])).unwrap();
        state.insert_post(post(base, root, root, &[])).unwrap();
        prop_assert_eq!(
            state.messages(base, &agent(base), Some(root + 1), 1)
                .unwrap()[0].id, root,
        );
        state.create(
            base + 10, name.clone(), base + 1, vec![],
            Budget::default(), &Principal::User,
        ).unwrap();
        prop_assert_eq!(
            state.messages(base + 10, &Principal::User, Some(root), 1),
            Err(Failure::UnknownMessage { message: root }),
        );
        prop_assert_eq!(
            state.validate_post(
                base + 10, &Principal::User, &name, &[], &[], Some(root),
            ), Err(Failure::UnknownMessage { message: root }),
        );
        prop_assert!(state.messages(base, &agent(base), None, 0).is_err());
        prop_assert!(state.messages(base, &agent(base), None, 201).is_err());
        state.pause(base, 0, true, &agent(base)).unwrap();
        prop_assert_eq!(
            state.recipients(base, &agent(base), &name, &[]),
            Err(Failure::Paused { group: base }),
        );
    }
}
