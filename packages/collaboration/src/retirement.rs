//! 退役身份离开群成员目录，历史协调者与投递来源继续可追溯。
use crate::*;

/// 移除活动成员；协调者退役后暂停群组，保留历史路由身份。
pub fn retire_agent(state: &mut State, agent: Id) -> Result<(), Failure> {
    let mut candidate = state.clone();
    for group in &mut candidate.groups {
        if !group.members.iter().any(|member| member.agent == agent) {
            continue;
        }
        group.revision = group
            .revision
            .checked_add(1)
            .ok_or_else(|| invalid("群组修订已耗尽"))?;
        group.preserve_legacy_automatic();
        group.members.retain(|member| member.agent != agent);
        group
            .automatic_sources
            .retain(|source| source_agent(source) != agent);
        if !group.automatic_exclusions.contains(&agent) {
            group.automatic_exclusions.push(agent);
        }
        for members in &mut group.member_groups {
            members.agents.retain(|id| *id != agent);
        }
        if group.coordinator == agent {
            group.paused = true;
        }
        group.validate_automatic()?;
    }
    for message in &mut candidate.messages {
        for delivery in &mut message.deliveries {
            if delivery.agent == agent
                && matches!(
                    delivery.state,
                    DeliveryState::Queued | DeliveryState::Blocked { .. }
                )
            {
                delivery.state = DeliveryState::Blocked {
                    reason: DeliveryBlock::Removed,
                };
            }
        }
    }
    *state = candidate;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(16))]

        #[test]
        fn retirement_preserves_message_identity_and_removes_delivery(
            base in 1u64..1_000_000,
            text in "[a-z]{1,16}",
        ) {
            let (mut state, owner, message) =
                crate::candidate_tests::fixture(base, text);
            state.insert_post(message.clone()).unwrap();
            let revision = state.groups[0].revision;
            retire_agent(&mut state, owner.agent).unwrap();
            prop_assert_eq!(state.groups[0].revision, revision + 1);
            prop_assert!(state.groups[0].members.iter()
                .all(|member| member.agent != owner.agent));
            prop_assert_eq!(state.messages[0].id, message.id);
            prop_assert_eq!(&state.messages[0].text, &message.text);
            prop_assert_eq!(state.messages[0].root, message.root);
            prop_assert_eq!(&state.messages[0].deliveries[0].state,
                &DeliveryState::Blocked { reason: DeliveryBlock::Removed });
            let retired = state.clone();
            retire_agent(&mut state, owner.agent).unwrap();
            prop_assert_eq!(state, retired);
        }

        #[test]
        fn retirement_of_coordinator_pauses_group_and_keeps_history(
            base in 1u64..1_000_000,
            text in "[a-z]{1,16}",
        ) {
            let (mut state, owner, message) =
                crate::candidate_tests::fixture(base, text);
            state.insert_post(message.clone()).unwrap();
            let coordinator = state.groups[0].coordinator;
            retire_agent(&mut state, coordinator).unwrap();
            prop_assert!(state.groups[0].paused);
            prop_assert_eq!(state.groups[0].coordinator, coordinator);
            prop_assert!(state.groups[0].members.iter()
                .all(|member| member.agent != coordinator));
            prop_assert!(state.groups[0].members.iter()
                .any(|member| member.agent == owner.agent));
            prop_assert_eq!(&state.messages, &vec![message]);
        }

        #[test]
        fn retirement_revision_exhaustion_preserves_original_state(
            base in 1u64..1_000_000,
            text in "[a-z]{1,16}",
        ) {
            let (mut state, owner, message) =
                crate::candidate_tests::fixture(base, text);
            state.insert_post(message).unwrap();
            state.groups[0].revision = u64::MAX;
            let before = state.clone();
            prop_assert!(retire_agent(&mut state, owner.agent).is_err());
            prop_assert_eq!(state, before);
        }
    }
}
