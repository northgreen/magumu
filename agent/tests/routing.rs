//! 失败后的候选准备归来源服务，调用身份在整个执行内保持唯一。
#[allow(dead_code)]
mod support;
use composition_compat::Data;
use composition_compat::portable::ServiceRef;
use magumu_agent::facts::FactBody;
use magumu_agent::model::{Finish, ModelEvent};
use magumu_agent::*;
use std::cell::Cell;
use std::rc::Rc;
use support::*;

fn provider_failure() -> CallFailure {
    CallFailure {
        invocation: None,
        kind: FailureKind::Http { status: 503 },
        domain: "test.provider".into(),
        code: "unavailable".into(),
        message: "候选暂时失效".into(),
        payload: Box::new(Data::Unsigned(503)),
    }
}
fn failed_model() -> Model {
    Model(Rc::new(|ctx, (_, observer, _)| {
        Box::pin(async move {
            let observer = ObserverClient::new(observer.object, ctx)?;
            if let Err(error) =
                observer.emit(ModelEvent::Delta("partial".into())).await?
            {
                return Ok(Err(error));
            }
            if let Err(error) =
                observer.emit(ModelEvent::Call(calls(1).remove(0))).await?
            {
                return Ok(Err(error));
            }
            Ok(Err(provider_failure()))
        })
    }))
}
#[tokio::test]
async fn source_reprepares_model_and_tool_bindings_after_drained_failure() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let trace = Trace::default();
            let harness = Harness::new(
                ExecutionId("reroute".into()),
                |ctx| {
                    turn(
                        ctx,
                        failed_model(),
                        vec![trace.binding(ctx, false, vec![1], vec![false])],
                        false,
                    )
                },
                quiet_events(),
            )
            .await;
            let mut harness = harness;
            let original = harness.services.turns.clone();
            let model = Model(Rc::new(|ctx, (request, observer, _)| {
                assert_eq!(request.id, "replacement-request");
                assert_eq!(request.tools[0].name, "replacement-tool");
                Box::pin(async move {
                    let observer = ObserverClient::new(observer.object, ctx)?;
                    let mut call = calls(1).remove(0);
                    call.id = InvocationId("replacement-call".into());
                    call.tool = "replacement-tool".into();
                    if let Err(error) =
                        observer.emit(ModelEvent::Call(call)).await?
                    {
                        return Ok(Err(error));
                    }
                    observer.emit(ModelEvent::Finish(Finish::tool_use())).await
                })
            }));
            let mut binding =
                trace.binding(&harness.context, false, vec![1], vec![false]);
            binding.definition.name = "replacement-tool".into();
            binding.generation = "replacement-generation".into();
            let mut replacement =
                turn(&harness.context, model, vec![binding], false);
            replacement.request.id = "replacement-request".into();
            let memory = harness.memory.clone();
            let source = TurnSource(Rc::new(move |ctx, (cursor, control)| {
                let (original, replacement, memory) =
                    (original.clone(), replacement.clone(), memory.clone());
                Box::pin(async move {
                    match cursor.turn {
                        0 => {
                            TurnSourceClient::new(original.object, ctx)?
                                .next(cursor, control)
                                .await
                        }
                        1 => {
                            assert_eq!(
                                control.status(&ctx).await?,
                                ControlState::Running
                            );
                            let model = cursor.previous_model.unwrap();
                            assert_eq!(model.failure, Some(provider_failure()));
                            assert_eq!(model.message.text, "partial");
                            let batch = cursor.previous_batch.unwrap();
                            assert_eq!(batch.replies.len(), 1);
                            assert!(batch.replies[0].output.is_err());
                            let receipt = cursor.confirmed.unwrap();
                            assert_eq!(receipt.confirmed.ordinal, 3);
                            assert_eq!(memory.snapshot().len(), 3);
                            Ok(Ok(NextTurn::Request(Box::new(replacement))))
                        }
                        2 => {
                            assert!(
                                cursor
                                    .previous_model
                                    .unwrap()
                                    .failure
                                    .is_none()
                            );
                            assert!(
                                cursor.previous_batch.unwrap().replies[0]
                                    .output
                                    .is_ok()
                            );
                            Ok(Ok(NextTurn::Finish))
                        }
                        _ => panic!("来源准备次数超出预期"),
                    }
                })
            }));
            harness.services.turns = ServiceRef::new(
                harness.context.publish(Rc::new(source)).unwrap(),
            )
            .unwrap();
            assert_eq!(harness.run().await, Outcome::Completed);
            assert_eq!(trace.completed.get(), 1);
            assert_eq!(
                *trace.prepared.borrow(),
                vec![InvocationId("replacement-call".into())]
            );
            assert!(!harness.signal.cancel.is_cancelled());
            harness.close().await;
        })
        .await;
}
#[tokio::test]
async fn memory_returns_original_failure_without_retry_or_global_cancel() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let attempts = Rc::new(Cell::new(0));
            let observed = attempts.clone();
            let delegate = Rc::new(failed_model());
            let model = Model(Rc::new(move |ctx, input| {
                observed.set(observed.get() + 1);
                (delegate.0)(ctx, input)
            }));
            let trace = Trace::default();
            let harness = Harness::new(
                ExecutionId("default-no-retry".into()),
                |ctx| {
                    turn(
                        ctx,
                        model,
                        vec![trace.binding(ctx, false, vec![1], vec![false])],
                        false,
                    )
                },
                quiet_events(),
            )
            .await;
            assert_eq!(
                harness.run().await,
                Outcome::Failed(provider_failure())
            );
            assert_eq!(attempts.get(), 1);
            assert!(trace.prepared.borrow().is_empty());
            assert!(!harness.signal.cancel.is_cancelled());
            let facts = harness.facts();
            assert_eq!(facts.len(), 4);
            assert!(matches!(facts[2].body, FactBody::ToolBatchCompleted(_)));
            harness.close().await;
        })
        .await;
}
#[tokio::test]
async fn repeated_call_id_across_turns_has_one_side_effect() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let trace = Trace::default();
            let model = Model(Rc::new(|ctx, (_, observer, _)| {
                Box::pin(async move {
                    let observer = ObserverClient::new(observer.object, ctx)?;
                    if let Err(error) = observer
                        .emit(ModelEvent::Call(calls(1).remove(0)))
                        .await?
                    {
                        return Ok(Err(error));
                    }
                    observer.emit(ModelEvent::Finish(Finish::tool_use())).await
                })
            }));
            let harness = Harness::new(
                ExecutionId("duplicate-round".into()),
                |ctx| {
                    turn(
                        ctx,
                        model,
                        vec![trace.binding(ctx, false, vec![1], vec![false])],
                        false,
                    )
                },
                quiet_events(),
            )
            .await;
            let Outcome::Failed(error) = harness.run().await else {
                panic!("跨轮调用身份复用必须失败");
            };
            assert_eq!(error.code, "reused_call_id");
            assert_eq!(trace.completed.get(), 1);
            assert_eq!(trace.prepared.borrow().len(), 1);
            let facts = harness.facts();
            let FactBody::ModelCompleted(model) = &facts[4].body else {
                panic!("第二轮助手事实必须保留去重失败");
            };
            assert_eq!(model.failure.as_ref().unwrap().code, "reused_call_id");
            let FactBody::ToolBatchCompleted(batch) = &facts[5].body else {
                panic!("第二轮调用必须保留拒绝配对");
            };
            assert_eq!(batch.replies.len(), 1);
            assert!(batch.replies[0].output.is_err());
            assert!(harness.signal.cancel.is_cancelled());
            harness.close().await;
        })
        .await;
}
