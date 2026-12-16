use super::*;
use crate::runner::WorkerEvent;
use tokio::sync::oneshot;

async fn faulted_scope_error() -> Error {
    use composition_compat::{Effect, Value};
    use std::{cell::Cell, rc::Rc};
    let application = Application::new();
    // 真实根启动后才签发用于清理失败回归的作用域。
    application.start().await.unwrap();
    let scope = application
        .scope("cleanup-failure-regression", vec![])
        .await
        .unwrap();
    let calls = Rc::new(Cell::new(0));
    let observed = calls.clone();
    let endpoint = application
        .executor()
        .endpoint(move |_, _| {
            let observed = observed.clone();
            Box::pin(async move {
                Ok(Effect::new(
                    Value::Null,
                    Box::new(move |_| {
                        Box::pin(async move {
                            observed.set(observed.get() + 1);
                            Err(composition_compat::Error::InvalidOperation(
                                "one-shot-cleanup-failed".into(),
                            ))
                        })
                    }),
                ))
            })
        })
        .unwrap();
    scope.context().invoke(endpoint, Value::Null).await.unwrap();
    let error = scope.clone().close().await.unwrap_err();
    assert!(scope.close().await.is_err());
    assert_eq!(calls.get(), 1, "Faulted 的 FnOnce 清理须保持一次调用");
    assert!(matches!(
        application.shutdown().await,
        Err(composition_compat::Error::Core(
            composition_core::Error::Faulted(_)
        ))
    ));
    Error::Protocol(error.to_string())
}

fn acknowledge(engine: &mut Engine) {
    for confirmation in std::mem::take(&mut engine.confirmations) {
        confirmation(None);
    }
}

#[tokio::test]
async fn closing_business_error_is_retained_without_blocking_stop_or_destroy() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for operation in [
                AgentLifecycleOperation::Stop,
                AgentLifecycleOperation::Destroy,
            ] {
                for error in [
                    Error::Model("business-failure".into()),
                    Error::Io("business-io-failure".into()),
                    Error::Interrupted,
                ] {
                    let root = tempfile::tempdir().unwrap();
                    let (mut engine, _, _registrations) =
                        crate::approval::regressions::fixture(root.path());
                    engine.begin_agent_lifecycle(1, operation).unwrap();
                    let (reply, received) = oneshot::channel();
                    engine
                        .lifecycle_waiters
                        .insert(1, vec![("Lifecycle", reply)]);
                    assert!(engine.controls[&3].cancel.is_cancelled());
                    // Done 的业务失败没有 CleanupFailed 事实，真实作用域已经排空。
                    engine.worker(WorkerEvent::Done {
                        run: 3,
                        result: Err(error.clone()),
                    });
                    assert!(engine.cleanup_failures.is_empty());
                    assert_eq!(engine.snapshot.agent_lifecycle[&1].error, None);
                    assert_eq!(
                        engine.snapshot.runs[&3].error,
                        Some(error.clone())
                    );
                    assert_eq!(
                        engine.snapshot.execution(2).unwrap().error,
                        Some(error.clone())
                    );
                    engine.checkpoints.clear();
                    engine.settle_agent_lifecycles().await;
                    acknowledge(&mut engine);
                    assert_eq!(received.await.unwrap(), Ok(1));
                    assert!(engine.snapshot.agent_lifecycle.is_empty());
                    assert_eq!(
                        engine.snapshot.retired_agents.contains_key(&1),
                        operation == AgentLifecycleOperation::Destroy
                    );
                    assert_eq!(
                        engine.snapshot.runs[&3].error,
                        Some(error.clone())
                    );
                    assert_eq!(
                        engine.snapshot.execution(2).unwrap().error,
                        Some(error)
                    );
                }
            }
        })
        .await;
}

#[tokio::test]
async fn cancelled_worker_cleanup_error_survives_and_destroy_cannot_retry_it() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for error in [faulted_scope_error().await, Error::Interrupted] {
                let root = tempfile::tempdir().unwrap();
                let (mut engine, _, _registrations) =
                    crate::approval::regressions::fixture(root.path());
                engine
                    .begin_agent_lifecycle(1, AgentLifecycleOperation::Destroy)
                    .unwrap();
                let (reply, received) = oneshot::channel();
                engine
                    .lifecycle_waiters
                    .insert(1, vec![("DestroyAgent", reply)]);
                assert!(engine.controls[&3].cancel.is_cancelled());
                engine.worker(WorkerEvent::CleanupFailed {
                    run: 3,
                    error: error.clone(),
                });
                engine.worker(WorkerEvent::Done {
                    run: 3,
                    result: Err(error.clone()),
                });
                assert_eq!(engine.snapshot.runs[&3].error, Some(error.clone()));
                assert_eq!(
                    engine.snapshot.tasks[&2].error,
                    Some(error.clone())
                );
                assert_eq!(engine.snapshot.runs[&3].state, RunState::Failed);
                assert_eq!(engine.snapshot.tasks[&2].state, TaskState::Failed);
                assert_eq!(
                    engine.snapshot.agent_lifecycle[&1].stage,
                    AgentLifecycleStage::Execution
                );
                engine.checkpoints.clear();
                engine.settle_agent_lifecycles().await;
                acknowledge(&mut engine);
                assert_eq!(received.await.unwrap(), Err(error.clone()));
                let path = root.path().join("failed-lifecycle.jsonl");
                let (mut journal, _) = Journal::open(&path).unwrap();
                journal.append(&engine.snapshot).unwrap();
                drop(journal);
                let (_journal, recovered) = Journal::open(&path).unwrap();
                assert_eq!(recovered.runs[&3].error, Some(error.clone()));
                assert_eq!(recovered.tasks[&2].error, Some(error.clone()));
                assert_eq!(
                    recovered.agent_lifecycle[&1].error,
                    Some(error.clone())
                );
                for _ in 0..2 {
                    assert_eq!(
                        engine.begin_agent_lifecycle(
                            1,
                            AgentLifecycleOperation::Destroy
                        ),
                        Err(error.clone())
                    );
                    assert_eq!(
                        engine.snapshot.agent_lifecycle[&1].error,
                        Some(error.clone())
                    );
                    assert!(engine.snapshot.agents.contains_key(&1));
                    assert!(!engine.snapshot.retired_agents.contains_key(&1));
                }
            }
        })
        .await;
}

#[tokio::test]
async fn cancelled_subdomain_preserves_cleanup_error_in_answer_and_owner() {
    subdomain_error(true).await;
}

#[tokio::test]
async fn cancelled_subdomain_business_error_does_not_block_owner() {
    subdomain_error(false).await;
}

async fn subdomain_error(cleanup_failed: bool) {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (mut engine, _, _registrations) =
                crate::approval::regressions::fixture(root.path());
            let child = engine.snapshot.agents.remove(&1).unwrap();
            let mut owner = child.clone();
            owner.id = 10;
            owner.current = None;
            engine.snapshot.agents.insert(10, owner);
            engine.snapshot.subagents.insert(
                3,
                crate::subagent::Domain {
                    read_only: false,
                    parent_sources: vec![],
                    max_steps: None,
                    parent_run: None,
                    owner_agent: Some(10),
                    owner_session: Some(4),
                    run: 3,
                    task: 2,
                    agent: child,
                    depth: 1,
                    drained: false,
                },
            );
            let (answer, received) = oneshot::channel();
            engine.child_answers.insert(3, answer);
            engine
                .begin_agent_lifecycle(10, AgentLifecycleOperation::Stop)
                .unwrap();
            let error = Error::Protocol("subdomain-cleanup-failed".into());
            if cleanup_failed {
                engine.worker(WorkerEvent::CleanupFailed {
                    run: 3,
                    error: error.clone(),
                });
            }
            engine.worker(WorkerEvent::Done {
                run: 3,
                result: Err(error.clone()),
            });
            acknowledge(&mut engine);
            let crate::components::policy::Answer::Subagent {
                error: actual,
                ..
            } = received.await.unwrap().unwrap()
            else {
                panic!("子域回复类型");
            };
            assert_eq!(actual, Some(error.clone()));
            assert_eq!(engine.snapshot.runs[&3].error, Some(error.clone()));
            assert_eq!(
                engine.snapshot.execution(2).unwrap().error,
                Some(error.clone())
            );
            assert_eq!(
                engine.snapshot.agent_lifecycle[&10].error,
                cleanup_failed.then_some(error)
            );
            assert!(engine.snapshot.subagents[&3].drained);
            if !cleanup_failed {
                engine.checkpoints.clear();
                engine.settle_agent_lifecycles().await;
                assert!(engine.snapshot.agent_lifecycle.is_empty());
                assert!(!engine.snapshot.agents[&10].enabled);
            }
        })
        .await;
}

#[tokio::test]
async fn destroy_removes_drained_btw_branches_with_or_without_a_parent_run() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (mut engine, _, _registrations) =
                crate::approval::regressions::fixture(root.path());
            let owner = engine.snapshot.agents[&1].clone();
            for (run, parent_run) in [(10, Some(3)), (20, None)] {
                let agent = run + 1;
                let session = run + 2;
                let task = run + 3;
                engine.snapshot.subagents.insert(
                    run,
                    crate::subagent::Domain {
                        read_only: true,
                        parent_sources: vec![],
                        max_steps: None,
                        parent_run,
                        owner_agent: Some(owner.id),
                        owner_session: Some(owner.session),
                        run,
                        task,
                        agent: Agent {
                            id: agent,
                            session,
                            current: None,
                            enabled: false,
                            ..owner.clone()
                        },
                        depth: 1,
                        drained: true,
                    },
                );
                engine.snapshot.sessions.insert(
                    session,
                    Session {
                        id: session,
                        recovery: Default::default(),
                        messages: vec![],
                        summaries: vec![],
                        context_tokens: 0,
                        context_revision: 0,
                    },
                );
                engine.snapshot.run_sessions.insert(run, session);
            }

            engine
                .begin_agent_lifecycle(
                    owner.id,
                    AgentLifecycleOperation::Destroy,
                )
                .unwrap();
            assert!(engine.controls[&3].cancel.is_cancelled());
            assert!(!engine.snapshot.subagents.is_empty());
            engine.worker(WorkerEvent::Done {
                run: 3,
                result: Err(Error::Cancelled),
            });
            engine.checkpoints.clear();
            engine.settle_agent_lifecycles().await;

            assert!(engine.snapshot.retired_agents.contains_key(&owner.id));
            assert!(engine.snapshot.subagents.is_empty());
            assert!(engine.snapshot.sessions.is_empty());
            assert!(engine.snapshot.run_sessions.is_empty());
            assert!(engine.btw_closing.is_empty());
            assert!(engine.instruction_releases.is_empty());
            assert_eq!(engine.snapshot.runs[&3].state, RunState::Cancelled);
        })
        .await;
}
