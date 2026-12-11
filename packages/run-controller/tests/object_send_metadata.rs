//! 真实模型、持久请求记录和原动作权限目录分别保留各自快照。
use magumu_run_controller::*;
use std::{collections::BTreeMap, rc::Rc};
#[allow(dead_code)]
#[path = "mail_delivery/support.rs"]
mod support;
use support::*;

#[tokio::test]
async fn recorded_tools_match_the_actual_model_request() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let model = ProbeModel::plain(false);
            let client = start_client(
                config(),
                BTreeMap::from([(
                    "test".into(),
                    model.clone() as Rc<dyn Model>,
                )]),
                Journal::memory(),
                Snapshot::default(),
            );
            let agent = add(&client, "sender", "test", root.path()).await;
            client
                .command(Command::SendMessage {
                    agent,
                    text: "核对发信目录".into(),
                    blocks: vec![],
                })
                .await
                .unwrap();
            let snapshot =
                wait(&client, |snapshot| done(snapshot, agent)).await;
            let run = snapshot
                .runs
                .values()
                .find(|run| run.agent == agent)
                .unwrap();
            assert_eq!(run.state, RunState::Completed);
            let request = model.requests.borrow()[0].clone();
            let record = &run.requests[0];
            assert_eq!(
                serde_json::to_value(&record.tools).unwrap(),
                serde_json::to_value(&request.tools).unwrap()
            );
            assert_eq!(record.system_prompt, request.messages[0].content);
            assert!(request.tools.iter().any(|tool| tool.name == "send"));
            assert!(
                !request.tools.iter().any(|tool| tool.name == "agent.send")
            );
            // 父执行和实时权限复核仍然读取原动作键。
            assert!(run.tools.iter().any(|tool| tool.name == "agent.send"));
            client.shutdown().await.unwrap();
        })
        .await;
}
