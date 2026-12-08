//! 普通请求与检视共用的交接工具可见性边界。
use super::*;

#[tokio::test]
async fn handoff_is_visible_only_for_explicit_tasks() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (mut engine, _, _registrations) =
                crate::approval::regressions::fixture(root.path());
            let agent = engine.snapshot.agents[&1].clone();
            for subject in [
                ExecutionSubject::Task(2),
                ExecutionSubject::ConversationTurn(2),
                ExecutionSubject::Subagent(2),
            ] {
                let execution = engine.snapshot.execution(2).unwrap().clone();
                engine.snapshot.tasks.clear();
                engine.snapshot.turns.clear();
                engine.snapshot.internal_executions.clear();
                match subject {
                    ExecutionSubject::Task(_) => {
                        let mut task = crate::Task {
                            execution,
                            budget: TaskBudget::default(),
                            usage: TaskUsage::default(),
                            completion: None,
                            acceptance: String::new(),
                            parent: None,
                            dependencies: vec![],
                        };
                        task.budget = task.budget.freeze(Some(32)).unwrap();
                        engine.snapshot.tasks.insert(2, task);
                    }
                    ExecutionSubject::ConversationTurn(_) => {
                        engine.snapshot.turns.insert(
                            2,
                            ConversationTurn {
                                execution,
                                session: 4,
                            },
                        );
                    }
                    ExecutionSubject::Subagent(_) => {
                        engine
                            .snapshot
                            .internal_executions
                            .insert(2, execution);
                    }
                }
                let tools = engine
                    .context_tools(&agent, engine.snapshot.execution(2), vec![])
                    .unwrap();
                assert_eq!(
                    tools.iter().any(|tool| tool.name == "agent.handoff"),
                    matches!(subject, ExecutionSubject::Task(_)),
                );
            }
            let idle = engine.context_tools(&agent, None, vec![]).unwrap();
            assert!(idle.iter().all(|tool| tool.name != "agent.handoff"));
            engine.client.application().shutdown().await.unwrap();
        })
        .await;
}
