//! 路由与投递增量的重放和局部来源回归。
use crate::candidate_tests::fixture;
use crate::*;
use proptest::prelude::*;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(16))]

    #[test]
    fn route_applies_once_and_keeps_original_message(
        base in 1u64..1_000_000, text in "[a-z]{1,16}",
    ) {
        let (mut state, mut owner, message) = fixture(base, text);
        state.insert_post(message.clone()).unwrap();
        owner.agent = base + 1;
        owner.input = base + 10;
        let decision = RoutingDecision {
            group: base, message: message.id, source: Principal::User,
            revision: 0, routing_revision: 0,
            recipients: vec![owner.agent], created_ms: base,
        };
        let candidate = route(&state, decision.clone(), &[owner]).unwrap();
        let duplicate = candidate.clone();
        let effects = candidate.apply_to(&mut state).unwrap();
        prop_assert_eq!(effects.len(), 1);
        prop_assert_eq!(&state.routes, &vec![decision]);
        prop_assert_eq!(&state.messages[0].text, &message.text);
        prop_assert_eq!(&state.messages[0].author, &message.author);
        prop_assert_eq!(&state.messages[0].deliveries[0],
            &message.deliveries[0]);
        let before = state.clone();
        prop_assert!(duplicate.apply_to(&mut state).is_err());
        prop_assert_eq!(state, before);
    }

    #[test]
    fn retry_applies_once_with_exact_withdraw_and_send(
        base in 1u64..1_000_000, text in "[a-z]{1,16}",
    ) {
        let (mut state, mut owner, message) = fixture(base, text);
        state.insert_post(message.clone()).unwrap();
        let old_input = owner.input;
        owner.input += 10;
        let candidate = retry(&state, &Principal::User, base,
            message.id, &owner, false).unwrap();
        let duplicate = candidate.clone();
        let effects = candidate.apply_to(&mut state).unwrap();
        prop_assert_eq!(&effects[0], &DeliveryEffect::Withdraw {
            agent: owner.agent, input: old_input,
        });
        prop_assert!(matches!(&effects[1], DeliveryEffect::Send {
            delivery, ..
        } if delivery.input == owner.input), "发送效果使用新输入身份");
        let before = state.clone();
        prop_assert!(duplicate.apply_to(&mut state).is_err());
        prop_assert_eq!(&state, &before);
        prop_assert!(retry(&state, &Principal::User, base,
            message.id, &owner, false).is_err());
    }

    #[test]
    fn session_selection_detects_late_delivery_before_any_write(
        base in 1u64..1_000_000, text in "[a-z]{1,16}",
    ) {
        let (mut state, owner, message) = fixture(base, text);
        state.insert_post(message.clone()).unwrap();
        let candidate = session_changed(&state, owner.agent, owner.session);
        let mut late = message;
        late.id += 10;
        late.root = late.id;
        late.deliveries[0].input += 10;
        state.insert_post(late).unwrap();
        let before = state.clone();
        prop_assert!(candidate.apply_to(&mut state).is_err());
        prop_assert_eq!(state, before);
    }
}
