//! 旧增量事件与详细绝对快照共享一次请求记账，重复快照保持幂等。
use magumu_run_controller::*;
use proptest::prelude::*;
use std::{cell::RefCell, collections::BTreeMap, rc::Rc, time::Duration};

proptest! {
    #![proptest_config(ProptestConfig::with_cases(8))]
    #[test]
    fn detailed_usage_replaces_legacy_usage_without_double_counting(
        text in "[a-z]{1,24}", input in 1u64..512, output in 1u64..128,
    ) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all().build().unwrap();
        runtime.block_on(tokio::task::LocalSet::new().run_until(async {
            let root = tempfile::tempdir().unwrap();
            let details = ModelUsage {
                input,
                output,
                cache_read: Some(input / 2),
                cache_write: None,
                reasoning: Some(output / 2),
            };
            let model = ScriptedModel(RefCell::new(
                std::collections::VecDeque::from([Ok(vec![
                    ModelEvent::Text(text.clone()),
                    // 复现旧事实屏障场景，并以两份相同绝对帧纠正总量。
                    ModelEvent::Usage { input: 17, output: 3 },
                    ModelEvent::UsageDetails(details.clone()),
                    ModelEvent::UsageDetails(details.clone()),
                    ModelEvent::Finished,
                ])]),
            ));
            let client = start(
                AgentSettings::demo(),
                BTreeMap::from([(
                    "test".into(), Rc::new(model) as Rc<dyn Model>,
                )]),
                Tools::default(), Journal::memory(), Snapshot::default(),
            ).unwrap().client;
            let agent = client.command(Command::CreateAgent {
                name: text.clone(), role: "reviewer".into(),
                model: "test".into(), workspace: root.path().into(),
            }).await.unwrap();
            let mut events = client.subscribe();
            let turn = client.command(Command::SendMessage {
                agent, text: text.clone(), blocks: vec![],
            }).await.unwrap();
            let snapshot = tokio::time::timeout(Duration::from_secs(5), async {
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
            assert_eq!(run.requests.len(), 1);
            assert_eq!(run.requests[0].usage.as_ref(), Some(&details));
            assert_eq!((run.input_tokens, run.output_tokens), (input, output));
            client.shutdown().await.unwrap();
        }));
    }
}
