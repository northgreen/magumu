//! 原生应用行为与内核事实屏障的同一路径验收。
use super::failure;
use super::*;
use crate::*;
use proptest::prelude::*;
use std::collections::{BTreeMap, VecDeque};
use std::time::Duration;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(8))]
    #[test]
    fn native_worker_confirms_real_kernel_facts(text in "[a-zA-Z0-9]{1,64}") {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all().build().unwrap();
        runtime.block_on(tokio::task::LocalSet::new().run_until(async {
            facts::CONFIRMED.with(|values| values.borrow_mut().clear());
            let root = tempfile::tempdir().unwrap();
            let journal = root.path().join("history.jsonl");
            let (storage, snapshot) = Journal::open(&journal).unwrap();
            let model = ScriptedModel(RefCell::new(VecDeque::from([
                Ok(vec![
                    ModelEvent::Text(text.clone()),
                    ModelEvent::Usage { input: 17, output: 3 },
                    ModelEvent::End(ModelFinish {
                        reason: StopReason::Stop,
                        raw_reason: Some("provider-stop".into()),
                    }),
                ]),
            ])));
            let client = start(
                config::AgentSettings::demo(),
                BTreeMap::from([(
                    "test".into(), Rc::new(model) as Rc<dyn Model>,
                )]),
                Tools::default(), storage, snapshot,
            ).unwrap().client;
            let agent = client.command(Command::CreateAgent {
                name: text.clone(), role: "reviewer".into(),
                model: "test".into(), workspace: root.path().into(),
            }).await.unwrap();
            let turn = client.command(Command::SendMessage {
                agent, text: text.clone(), blocks: vec![],
            }).await.unwrap();
            let snapshot = tokio::time::timeout(Duration::from_secs(5), async {
                let mut events = client.subscribe();
                loop {
                    let snapshot = client.snapshot().await.unwrap();
                    if snapshot.turns[&turn].execution.state
                        == TaskState::Completed
                    {
                        break snapshot;
                    }
                    events.recv().await.unwrap();
                }
            }).await.unwrap();
            let run = snapshot.runs.values().next().unwrap();
            assert_eq!(run.text, text);
            assert!(run.requests[0].parent_request.is_none());
            assert_eq!(run.requests[0].usage.as_ref().unwrap().input, 17);
            facts::CONFIRMED.with(|values| {
                let values = values.borrow();
                assert_eq!(values.iter().map(|(_, kind)| *kind)
                    .collect::<Vec<_>>(), vec![0, 1, 3]);
                for (index, (sequence, _)) in values.iter().enumerate() {
                    assert_eq!(sequence.execution, identity::execution(run.id));
                    assert_eq!(sequence.owner_epoch,
                        identity::owner(run.id, run.lease));
                    assert_eq!(sequence.ordinal, index as u64 + 1);
                }
            });
            client.shutdown().await.unwrap();
            let (_, recovered) = Journal::open(&journal).unwrap();
            assert_eq!(recovered.runs[&run.id].state, RunState::Completed);
            assert_eq!(recovered.runs[&run.id].text, text);
        }));
    }

    #[test]
    fn typed_failure_round_trip_is_invocation_bound(
        invocation in "[a-z]{1,32}", timeout_ms in 1u64..100_000,
    ) {
        let failures = failure::Failures::default();
        let original = Error::ModelTimeout {
            phase: ModelTimeoutPhase::ResponseBody, timeout_ms,
        };
        let mut wire = failures.encode(original.clone(),
            Some(k::InvocationId(invocation.clone())));
        prop_assert_eq!(failures.decode(&wire), original);
        wire.invocation = Some(k::InvocationId(format!("{invocation}-other")));
        prop_assert!(matches!(failures.decode(&wire), Error::Protocol(_)));
        wire.invocation = None;
        prop_assert!(matches!(failures.decode(&wire), Error::Protocol(_)));
        wire.invocation = Some(k::InvocationId(invocation));
        if let composition_compat::Data::Map(fields) = wire.payload.as_mut() {
            fields.insert("token".into(),
                composition_compat::Data::Unsigned(u64::MAX));
        }
        prop_assert!(matches!(failures.decode(&wire), Error::Protocol(_)));
    }

    #[test]
    fn model_scope_failure_tokens_reject_call_scope_retagging(
        invocation in "[a-z]{1,32}", timeout_ms in 1u64..100_000,
    ) {
        let failures = failure::Failures::default();
        for original in [
            Error::RequestInterrupted,
            Error::ModelTimeout {
                phase: ModelTimeoutPhase::ResponseBody,
                timeout_ms,
            },
        ] {
            let wire = failures.encode(original.clone(), None);
            prop_assert_eq!(failures.decode(&wire), original);
            for index in 0..2 {
                let tagged = wire.clone().for_call(k::InvocationId(
                    format!("{invocation}-{index}"),
                ));
                // 执行级模型错误由Adapter显式还原，底层令牌仍严格绑定。
                prop_assert!(matches!(failures.decode(&tagged),
                    Error::Protocol(_)));
            }
        }
    }

    #[test]
    fn replay_keeps_opaque_items_and_summary(
        body in "[a-zA-Z0-9]{1,64}", summary in "[a-z]{1,64}",
    ) {
        let replay = ModelReplay {
            domain: "probe".into(),
            items: vec![serde_json::json!({
                "type": "reasoning", "encrypted_content": body,
            })],
            summary: vec![summary],
        };
        let neutral = convert::replay(&replay).unwrap();
        prop_assert_eq!(convert::old_replay(&neutral).unwrap(), replay);
    }
}
