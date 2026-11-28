use magumu_agent::*;
use serde_json::json;
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, VecDeque},
    rc::Rc,
    time::Duration,
};
struct Rendezvous(Rc<Cell<usize>>, Rc<tokio::sync::Notify>);
impl Tool for Rendezvous {
    fn execute(
        &self,
        _: ToolContext,
        _: serde_json::Value,
    ) -> LocalFuture<Result<serde_json::Value>> {
        let (n, notify) = (self.0.clone(), self.1.clone());
        Box::pin(async move {
            n.set(n.get() + 1);
            if n.get() == 2 {
                notify.notify_waiters();
            } else {
                notify.notified().await;
            }
            Ok(json!({"ok":true}))
        })
    }
}
#[tokio::test]
async fn readonly_parallel_tools_overlap_and_finish_with_paired_results() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let tools = Tools::default();
            let n = Rc::new(Cell::new(0));
            let notify = Rc::new(tokio::sync::Notify::new());
            let _registration = tools
                .register(
                    ToolSpec {
                        default_policy: None,
                        name: "test.parallel".into(),
                        description: "rendezvous".into(),
                        input: json!({"type":"object"}),
                        output: json!({"type":"object"}),
                        permission: Permission::Read,
                        parallel: true,
                        generation: 0,
                    },
                    Rendezvous(n.clone(), notify),
                )
                .unwrap();
            let mut config = Config::demo();
            config.roles[1].tools.push("test.parallel".into());
            let model = ScriptedModel(RefCell::new(VecDeque::from([Ok(vec![
                ModelEvent::Call(ToolCall {
                    id: "a".into(),
                    name: "test.parallel".into(),
                    arguments: json!({}),
                }),
                ModelEvent::Call(ToolCall {
                    id: "b".into(),
                    name: "test.parallel".into(),
                    arguments: json!({}),
                }),
                ModelEvent::Finished,
            ])])));
            let client = start(
                config,
                BTreeMap::from([("test".into(), Rc::new(model) as Rc<dyn Model>)]),
                tools,
                Journal::memory(),
                Snapshot::default(),
            )
            .unwrap();
            let dir = tempfile::tempdir().unwrap();
            let a = client
                .command(Command::CreateAgent {
                    name: "r".into(),
                    role: "reviewer".into(),
                    model: "test".into(),
                    workspace: dir.path().into(),
                })
                .await
                .unwrap();
            let t = client
                .command(Command::CreateTask {
                    title: "parallel".into(),
                    acceptance: "".into(),
                    parent: None,
                    dependencies: vec![],
                })
                .await
                .unwrap();
            client
                .command(Command::Assign {
                    task: t,
                    agent: a,
                    revision: 0,
                })
                .await
                .unwrap();
            tokio::time::timeout(Duration::from_secs(3), async {
                let mut events = client.subscribe();
                loop {
                    let s = client.snapshot().await.unwrap();
                    if s.tasks[&t].state == TaskState::AwaitingReview {
                        assert_eq!(s.tools.len(), 2);
                        assert!(s.tools.iter().all(|t| t.state == "completed"));
                        break;
                    }
                    let _ = events.recv().await;
                }
            })
            .await
            .unwrap();
            assert_eq!(n.get(), 2);
            client.shutdown().await.unwrap();
        })
        .await;
}
