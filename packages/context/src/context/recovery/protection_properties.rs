//! 用构造时记录的批次/槽位作为独立oracle，验证恢复保护闭包和持久化门槛。
use super::*;
use proptest::prelude::*;

struct Batch {
    ordinals: Vec<usize>,
    names: Vec<String>,
}

fn history(groups: &[Vec<u8>], body: &str) -> (Vec<Message>, Vec<Batch>) {
    let mut messages = Vec::new();
    let mut batches = Vec::new();
    for (index, names) in groups.iter().enumerate() {
        let run = Some(100 + index as u64);
        let mut owner = Message::text("assistant", body);
        owner.run = run;
        owner.calls = names
            .iter()
            .enumerate()
            .map(|(slot, name)| crate::ToolCall {
                id: format!("shared-id-{slot}"),
                name: format!("tool-{name}"),
                arguments: serde_json::json!({}),
            })
            .collect();
        let mut batch = Batch {
            ordinals: vec![messages.len()],
            names: owner.calls.iter().map(|call| call.name.clone()).collect(),
        };
        messages.push(owner);
        for slot in 0..names.len() {
            let mut result = Message::text("tool", body);
            result.run = run;
            result.call_id = Some(format!("shared-id-{slot}"));
            batch.ordinals.push(messages.len());
            messages.push(result);
        }
        batches.push(batch);
    }
    (messages, batches)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    #[test]
    fn generated_tool_groups_keep_owner_slots_and_protection_closed(
        groups in proptest::collection::vec(
            proptest::collection::vec(0u8..4, 1..4), 1..7,
        ),
        body in ".{0,32}",
        marked in any::<usize>(),
        retained in 0usize..4,
        durable in any::<usize>(),
        permitted in any::<bool>(),
    ) {
        let (messages, batches) = history(&groups, &body);
        let original = serde_json::to_value(&messages).unwrap();
        let mut state = RecoveryState {
            next_message: 1000, ..Default::default()
        };
        state.synchronize(9, &messages).unwrap();
        for batch in &batches {
            let owner_id = 1001 + batch.ordinals[0] as u64;
            for (slot, ordinal) in batch.ordinals.iter().skip(1).enumerate() {
                let call = state.sources[*ordinal].reference.call
                    .as_ref().unwrap();
                prop_assert_eq!(call.owner, owner_id);
                prop_assert_eq!(call.slot, slot);
            }
        }

        let marked = marked % messages.len();
        state.restored.push(state.sources[marked].reference.message);
        let policy = ProjectionProtection {
            recent_tokens: 0,
            tool_retention: BTreeMap::from([("tool-0".into(), retained)]),
        };
        let mut expected: BTreeSet<_> = batches.last().unwrap().ordinals
            .iter().copied().collect();
        let mut remaining = retained;
        for batch in batches.iter().rev() {
            let mut keep = batch.ordinals.contains(&marked);
            for name in batch.names.iter().rev() {
                if name == "tool-0" && remaining > 0 {
                    remaining -= 1;
                    keep = true;
                }
            }
            if keep {
                expected.extend(batch.ordinals.iter().copied());
            }
        }
        prop_assert_eq!(
            state.protected_messages(&messages, &policy), expected.clone(),
        );

        for entry in state.sources.clone() {
            let mut source = entry.reference;
            source.part = SourcePart::Content;
            state.reduce(&messages, source, 0).unwrap();
        }
        let durable = durable % (messages.len() + 1);
        state.rebuild(
            &messages, durable, &policy, permitted, "generated_protection",
        );
        for (ordinal, operation) in state.operations.iter().enumerate() {
            let should_apply = permitted && ordinal < durable
                && !expected.contains(&ordinal);
            prop_assert_eq!(
                matches!(operation.status, ProjectionStatus::Applied { .. }),
                should_apply,
            );
        }
        let hidden = state.hidden_messages();
        for (index, message) in messages.iter().enumerate() {
            let projected = state.project_message(
                index, message, false, &hidden,
            );
            prop_assert_eq!(&projected.role, &message.role);
            prop_assert_eq!(&projected.call_id, &message.call_id);
            prop_assert_eq!(serde_json::to_value(&projected.calls).unwrap(),
                serde_json::to_value(&message.calls).unwrap());
        }
        prop_assert_eq!(serde_json::to_value(&messages).unwrap(), original);
    }
}
