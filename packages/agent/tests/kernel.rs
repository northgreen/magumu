mod support;

use composition_compat::portable::ServiceRef;
use magumu_agent::facts::{Fact, FactBody};
use magumu_agent::model::ModelEvent;
use magumu_agent::*;
use proptest::prelude::*;
use std::cell::Cell;
use std::rc::Rc;
use support::*;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]
    #[test]
    fn an_unused_serial_tool_keeps_the_called_batch_parallel(
        count in 2usize..8,
    ) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all().build().unwrap();
        runtime.block_on(tokio::task::LocalSet::new().run_until(async {
            let barrier = Rc::new(tokio::sync::Barrier::new(count));
            let trace = Trace {
                barrier: Some(barrier),
                ..Trace::default()
            };
            let harness = Harness::new(
                ExecutionId("unused-serial".into()),
                |ctx| {
                    let called = trace.binding(
                        ctx, false, vec![1; count], vec![false; count],
                    );
                    let mut unused = trace.binding(
                        ctx, true, vec![1; count], vec![false; count],
                    );
                    unused.definition.name = "unused".into();
                    turn(ctx, scripted_model(calls(count), String::new()),
                        vec![called, unused], false)
                },
                quiet_events(),
            ).await;
            let outcome = tokio::time::timeout(
                std::time::Duration::from_secs(5), harness.run(),
            ).await.expect("未调用工具的串行声明阻塞了并发批次");
            assert_eq!(outcome, Outcome::Completed);
            assert_eq!(trace.peak.get(), count);
            harness.close().await;
        }));
    }

    #[test]
    fn abnormal_finish_cancels_drains_and_prevents_tools(
        reason_index in 0usize..4, count in 1usize..8,
        text in ".{0,64}", raw in ".{129,160}",
    ) {
        use magumu_agent::model::{Finish, StopReason};
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all().build().unwrap();
        runtime.block_on(tokio::task::LocalSet::new().run_until(async {
            let reason = [StopReason::Length, StopReason::ContentFilter,
                StopReason::Error, StopReason::Aborted][reason_index];
            let drained = Rc::new(Cell::new(false));
            let done = drained.clone();
            let partial = text.clone();
            let model = Model(Rc::new(move |ctx, (_, observer, control)| {
                let (done, text, raw) =
                    (done.clone(), partial.clone(), raw.clone());
                Box::pin(async move {
                    let wait = control.subscribe(&ctx).await?;
                    let observer = ObserverClient::new(observer.object, ctx)?;
                    if let Err(error) = observer.emit(
                        ModelEvent::Delta(text),
                    ).await? { return Ok(Err(error)); }
                    for call in calls(count) {
                        if let Err(error) = observer.emit(
                            ModelEvent::Call(call),
                        ).await? { return Ok(Err(error)); }
                    }
                    let result = observer.emit(ModelEvent::Finish(Finish {
                        reason, raw_reason: Some(raw),
                    })).await?;
                    assert!(result.is_err());
                    if reason == StopReason::Aborted {
                        assert!(wait.wait().await?);
                        wait.release().await?;
                    } else {
                        wait.release().await?;
                        assert!(!wait.wait().await?);
                    }
                    tokio::time::sleep(
                        std::time::Duration::from_millis(2),
                    ).await;
                    done.set(true);
                    Ok(result)
                })
            }));
            let trace = Trace::default();
            let harness = Harness::new(ExecutionId("abnormal-finish".into()),
                |ctx| turn(ctx, model, vec![trace.binding(
                    ctx, false, vec![1; count], vec![false; count],
                )], false), quiet_events()).await;
            let outcome = harness.run().await;
            if reason == StopReason::Aborted {
                assert_eq!(outcome, Outcome::Cancelled);
            } else {
                let Outcome::Failed(error) = outcome else {
                    panic!("异常终态应失败");
                };
                assert_eq!(error.code, ["model_length", "model_content_filter",
                    "model_error"][reason_index]);
            }
            assert!(drained.get());
            assert!(trace.prepared.borrow().is_empty());
            let facts = harness.facts();
            let FactBody::ModelCompleted(model) = &facts[1].body else {
                panic!("异常终态应保留模型事实");
            };
            assert_eq!(model.message.text, text);
            assert_eq!(model.message.finish.as_ref().unwrap().reason, reason);
            assert_eq!(model.message.finish.as_ref().unwrap().raw_reason
                .as_ref().unwrap().chars().count(), 128);
            assert!(matches!(facts[2].body, FactBody::ToolBatchCompleted(_)));
            harness.close().await;
        }));
    }

    #[test]
    fn second_request_contains_assistant_and_ordered_tool_outputs(
        count in 1usize..8, initial in ".{1,64}",
    ) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all().build().unwrap();
        runtime.block_on(tokio::task::LocalSet::new().run_until(async {
            let rounds = Rc::new(Cell::new(0));
            let observed = rounds.clone();
            let original = initial.clone();
            let model = Model(Rc::new(move |ctx, (request, observer, _)| {
                let round = observed.get();
                observed.set(round + 1);
                assert_eq!(request.messages[0].text, original);
                if round == 1 {
                    assert_eq!(request.messages.len(), count + 2);
                    assert_eq!(request.messages[1].role, "assistant");
                    assert_eq!(request.messages[1].calls, calls(count));
                    for (index, message) in request.messages[2..].iter()
                        .enumerate()
                    {
                        assert_eq!(message.role, "tool");
                        assert_eq!(message.replies.len(), 1);
                        assert_eq!(message.replies[0].invocation,
                            calls(count)[index].id);
                        assert_eq!(message.replies[0].output.as_ref()
                            .unwrap().value,
                            composition_compat::Data::Unsigned(index as u64));
                    }
                } else {
                    assert_eq!(round, 0);
                    assert_eq!(request.messages.len(), 1);
                }
                Box::pin(async move {
                    let observer = ObserverClient::new(observer.object, ctx)?;
                    if round == 0 {
                        for call in calls(count) {
                            if let Err(error) = observer.emit(
                                ModelEvent::Call(call),
                            ).await? { return Ok(Err(error)); }
                        }
                    }
                    let finish = if round == 0 {
                        magumu_agent::model::Finish::tool_use()
                    } else { magumu_agent::model::Finish::stop() };
                    observer.emit(ModelEvent::Finish(finish)).await
                })
            }));
            let trace = Trace::default();
            let harness = Harness::new(ExecutionId("conversation".into()),
                |ctx| {
                    let mut turn = turn(ctx, model, vec![trace.binding(
                        ctx, false, vec![1; count], vec![false; count],
                    )], false);
                    let mut message =
                        magumu_agent::content::Message::assistant();
                    message.role = "user".into();
                    message.text = initial;
                    turn.request.messages = vec![message];
                    turn
                }, quiet_events()).await;
            assert_eq!(harness.run().await, Outcome::Completed);
            assert_eq!(rounds.get(), 2);
            assert_eq!(trace.completed.get(), count);
            harness.close().await;
        }));
    }

    #[test]
    fn failure_wire_retains_domain_code_and_transport_class(
        status in 100u64..600, domain in "[a-z]{1,16}",
        code in "[a-z_]{1,32}", phase in "[a-z]{1,16}",
        timeout in any::<bool>(),
    ) {
        use composition_compat::{ComponentValue, Data};
        let failure = CallFailure {
            invocation: Some(InvocationId(code.clone())),
            kind: if timeout {
                FailureKind::Timeout { phase }
            } else {
                FailureKind::Http { status }
            },
            domain, code, message: String::new().into(),
            payload: Box::new(Data::List(vec![Data::Unsigned(status)])),
        };
        let wire = failure.clone().into_value().unwrap();
        prop_assert_eq!(CallFailure::from_value(wire).unwrap(), failure);
    }

    #[test]
    fn missing_terminal_retains_partial_and_rejects_tools(
        count in 1usize..8, text in ".{0,64}",
    ) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all().build().unwrap();
        runtime.block_on(tokio::task::LocalSet::new().run_until(async {
            let trace = Trace::default();
            let partial = text.clone();
            let model = Model(Rc::new(move |ctx, (_, observer, _)| {
                let text = partial.clone();
                Box::pin(async move {
                    let observer = ObserverClient::new(observer.object, ctx)?;
                    if let Err(error) = observer.emit(
                        ModelEvent::Delta(text),
                    ).await? {
                        return Ok(Err(error));
                    }
                    for call in calls(count) {
                        if let Err(error) = observer.emit(
                            ModelEvent::Call(call),
                        ).await? {
                            return Ok(Err(error));
                        }
                    }
                    Ok(Ok(()))
                })
            }));
            let harness = Harness::new(
                ExecutionId(format!("missing-terminal-{count}")),
                |ctx| turn(ctx, model,
                    vec![trace.binding(ctx, false, vec![1; count],
                        vec![false; count])], false),
                quiet_events(),
            ).await;
            let Outcome::Failed(error) = harness.run().await else {
                panic!("缺少终态应返回协议错误");
            };
            assert_eq!(error.kind, FailureKind::Protocol);
            assert!(trace.prepared.borrow().is_empty());
            let facts = harness.facts();
            let FactBody::ModelCompleted(model) = &facts[1].body else {
                panic!("缺少模型事实");
            };
            assert_eq!(model.message.text, text);
            let FactBody::ToolBatchCompleted(batch) = &facts[2].body else {
                panic!("缺少拒绝调用的批次事实");
            };
            assert_eq!(batch.replies.len(), count);
            assert!(batch.replies.iter().all(|reply| reply.output.is_err()));
            harness.close().await;
        }));
    }

    #[test]
    fn confirmation_failure_blocks_side_effects(
        count in 1usize..8, failed_ordinal in 1u64..4,
    ) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all().build().unwrap();
        runtime.block_on(tokio::task::LocalSet::new().run_until(async {
            let trace = Trace::default();
            let mut harness = Harness::new(
                ExecutionId(format!("barrier-{count}-{failed_ordinal}")),
                |ctx| turn(ctx, scripted_model(calls(count), String::new()),
                    vec![trace.binding(ctx, false, vec![1; count],
                        vec![false; count])], false),
                quiet_events(),
            ).await;
            let record = harness.services.facts.clone();
            let confirm = harness.services.facts.clone();
            let failed = Rc::new(std::cell::RefCell::new(None));
            let facts = Facts {
                record: Rc::new(move |ctx, fact| {
                    let record = record.clone();
                    Box::pin(async move {
                        FactsClient::new(record.object, ctx)?.record(fact).await
                    })
                }),
                confirm: Rc::new(move |ctx, sequence| {
                    let confirm = confirm.clone();
                    let failed = failed.clone();
                    Box::pin(async move {
                        if sequence.ordinal == failed_ordinal {
                            let error = sequence.annotate(CallFailure::kernel(
                                FailureKind::Storage,
                                "injected_storage_failure", "确认失败"));
                            *failed.borrow_mut() = Some(error);
                        }
                        if let Some(error) = failed.borrow().clone() {
                            return Ok(Err(error));
                        }
                        FactsClient::new(confirm.object, ctx)?
                            .confirm(sequence).await
                    })
                }),
            };
            harness.services.facts = ServiceRef::new(
                harness.context.publish(Rc::new(facts)).unwrap(),
            ).unwrap();
            let Outcome::Failed(error) = harness.run().await else {
                panic!("确认失败应终止准入");
            };
            assert_eq!(error.kind, FailureKind::Storage);
            let composition_compat::Data::Map(payload) = *error.payload else {
                panic!("存储失败需要具体序号");
            };
            let Some(composition_compat::Data::Map(sequence)) =
                payload.get("failed_sequence") else {
                    panic!("缺少失败序号");
                };
            assert_eq!(sequence["ordinal"],
                composition_compat::Data::Unsigned(failed_ordinal));
            if failed_ordinal < 3 {
                assert!(trace.prepared.borrow().is_empty());
                assert_eq!(trace.completed.get(), 0);
            } else {
                assert_eq!(trace.completed.get(), count);
                let facts = harness.facts();
                let FactBody::ToolBatchCompleted(batch) = &facts[2].body else {
                    panic!("已有副作用应保留原序完成事实");
                };
                assert_eq!(batch.replies.len(), count);
                assert!(batch.replies.iter().all(|reply| reply.output.is_ok()));
            }
            let facts = harness.facts();
            if failed_ordinal == 1 {
                assert!(facts.iter().all(|fact|
                    !matches!(fact.body, FactBody::ModelCompleted(_))));
            }
            let completed = trace.completed.get();
            assert!(matches!(harness.run().await, Outcome::Failed(_)));
            assert_eq!(trace.completed.get(), completed);
            assert_eq!(harness.facts().iter().filter(|fact|
                matches!(fact.body, FactBody::RequestPrepared(_))).count(), 1);
            harness.close().await;
        }));
    }

    #[test]
    fn batches_pair_in_original_order(
        delays in prop::collection::vec(1u64..5, 0..12),
        failures in prop::collection::vec(any::<bool>(), 12),
        serial in any::<bool>(),
        binding_serial in any::<bool>(),
        text in ".{0,64}",
    ) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all().build().unwrap();
        runtime.block_on(tokio::task::LocalSet::new().run_until(async {
            let count = delays.len();
            let barrier = if !serial && !binding_serial && count > 0 {
                Some(Rc::new(tokio::sync::Barrier::new(count)))
            } else {
                None
            };
            let trace = Trace { barrier, ..Trace::default() };
            let expected = calls(count);
            let scripted = expected.clone();
            let harness = Harness::new(
                ExecutionId(format!("batch-{count}")),
                |ctx| turn(
                    ctx, scripted_model(scripted, text.clone()),
                    vec![trace.binding(ctx, binding_serial, delays, failures)],
                    serial,
                ), quiet_events(),
            ).await;
            assert_eq!(harness.run().await, Outcome::Completed);
            assert_eq!(trace.active.get(), 0);
            assert_eq!(trace.completed.get(), count);
            assert_eq!(
                *trace.prepared.borrow(),
                expected.iter().map(|call| call.id.clone()).collect::<Vec<_>>()
            );
            if serial || binding_serial {
                assert!(trace.peak.get() <= 1);
            } else if count > 1 {
                assert_eq!(trace.peak.get(), count);
            }
            let facts = harness.facts();
            let model = facts.iter().find_map(|fact| match &fact.body {
                FactBody::ModelCompleted(model) => Some(model),
                _ => None,
            }).unwrap();
            assert_eq!(model.message.text, text);
            if count > 0 {
                let batch = facts.iter().find_map(|fact| match &fact.body {
                    FactBody::ToolBatchCompleted(batch) => Some(batch),
                    _ => None,
                }).unwrap();
                assert_eq!(batch.calls, expected);
                assert_eq!(batch.replies.len(), count);
                for (call, reply) in batch.calls.iter().zip(&batch.replies) {
                    assert_eq!(call.id, reply.invocation);
                    if let Err(failure) = &reply.output {
                        assert_eq!(failure.invocation.as_ref(), Some(&call.id));
                    }
                }
            }
            assert!(matches!(facts.last().unwrap().body, FactBody::Drained(_)));
            harness.close().await;
        }));
    }

    #[test]
    fn facts_are_idempotent_and_owner_scoped(
        execution in "[a-z]{1,32}",
        turns in prop::collection::vec(0u64..1000, 1..64),
    ) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all().build().unwrap();
        runtime.block_on(tokio::task::LocalSet::new().run_until(async {
        let execution = ExecutionId(execution);
        let harness = Harness::new(execution.clone(), |ctx| turn(
            ctx, scripted_model(vec![], String::new()), vec![], false,
        ), quiet_events()).await;
        let memory = FactsClient::new(harness.services.facts.object.clone(),
            harness.context.clone()).unwrap();
        let foreign = MemorySession::new(execution.clone(), turn(
            &harness.context, scripted_model(vec![], String::new()),
            vec![], false,
        ));
        let (_, foreign) = foreign.publish(&harness.context, &harness.owner)
            .await.unwrap();
        let foreign = FactsClient::new(foreign.object,
            harness.context.clone()).unwrap();
        for turn in turns {
            let fact = Fact {
                execution: execution.clone(), turn,
                body: FactBody::Drained(Outcome::Completed),
            };
            let sequence = memory.record(fact.clone()).await.unwrap().unwrap();
            assert_eq!(
                memory.record(fact.clone()).await.unwrap().unwrap(),
                sequence.clone()
            );
            let receipt = memory.confirm(sequence.clone())
                .await.unwrap().unwrap();
            assert!(receipt.confirmed.ordinal >= sequence.ordinal);
            assert_eq!(memory.confirm(sequence.clone())
                .await.unwrap().unwrap(), receipt);
            assert!(foreign.confirm(sequence.clone()).await.unwrap().is_err());
            let mut conflict = fact;
            conflict.body = FactBody::Drained(Outcome::Stopped);
            assert_eq!(memory.record(conflict).await.unwrap().unwrap_err().kind,
                FailureKind::Conflict);
            let mut unknown = sequence.clone();
            unknown.ordinal = u64::MAX;
            assert_eq!(memory.confirm(unknown).await.unwrap().unwrap_err().kind,
                FailureKind::UnknownSequence);
            let mut wrong_execution = sequence;
            wrong_execution.execution.0.push('!');
            assert_eq!(memory.confirm(wrong_execution)
                .await.unwrap().unwrap_err().kind,
                FailureKind::Ownership);
        }
        harness.close().await;
        }));
    }
}

#[tokio::test]
async fn warm_stop_preserves_active_work_and_pairs_skipped_calls() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let trace = Trace::default();
            let harness = Harness::new(
                ExecutionId("warm-stop".into()),
                |ctx| {
                    turn(
                        ctx,
                        scripted_model(calls(3), String::new()),
                        vec![trace.binding(
                            ctx,
                            true,
                            vec![5; 3],
                            vec![false; 3],
                        )],
                        false,
                    )
                },
                quiet_events(),
            )
            .await;
            let stop = async {
                trace.started.notified().await;
                harness.signal.stop.cancel();
            };
            let (outcome, ()) = tokio::join!(harness.run(), stop);
            assert_eq!(outcome, Outcome::Stopped);
            assert_eq!(trace.active.get(), 0);
            assert_eq!(trace.completed.get(), 1);
            let facts = harness.facts();
            let FactBody::ToolBatchCompleted(batch) = &facts[2].body else {
                panic!("温停应保留完整批次");
            };
            assert_eq!(batch.replies.len(), 3);
            assert!(batch.replies[0].output.is_ok());
            assert!(
                batch.replies[1..].iter().all(|reply| reply.output.is_err())
            );
            harness.close().await;
        })
        .await;
}

#[tokio::test]
async fn strong_cancel_waits_for_real_model_drain() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let started = Rc::new(tokio::sync::Notify::new());
            let drained = Rc::new(Cell::new(false));
            let ready = started.clone();
            let done = drained.clone();
            let model = Model(Rc::new(move |ctx, (_, observer, control)| {
                let (ready, done) = (ready.clone(), done.clone());
                Box::pin(async move {
                    let observer =
                        ObserverClient::new(observer.object, ctx.clone())?;
                    let cancellation = control.subscribe(&ctx).await?;
                    if let Err(error) = observer
                        .emit(ModelEvent::Delta("partial".into()))
                        .await?
                    {
                        return Ok(Err(error));
                    }
                    ready.notify_one();
                    assert!(cancellation.wait().await?);
                    cancellation.release().await?;
                    tokio::time::sleep(std::time::Duration::from_millis(5))
                        .await;
                    done.set(true);
                    Ok(Err(CallFailure::cancelled()))
                })
            }));
            let harness = Harness::new(
                ExecutionId("cancel-model".into()),
                |ctx| turn(ctx, model, vec![], false),
                quiet_events(),
            )
            .await;
            let cancel = async {
                started.notified().await;
                harness.signal.cancel.cancel();
            };
            let (outcome, ()) = tokio::join!(harness.run(), cancel);
            assert_eq!(outcome, Outcome::Cancelled);
            assert!(drained.get());
            let facts = harness.facts();
            let FactBody::ModelCompleted(model) = &facts[1].body else {
                panic!("缺少模型完成事实");
            };
            assert_eq!(model.message.text, "partial");
            assert!(model.failure.is_some());
            assert!(matches!(facts.last().unwrap().body, FactBody::Drained(_)));
            harness.close().await;
        })
        .await;
}

#[tokio::test]
async fn delta_failure_drains_provider_and_preserves_partial_text() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let drained = Rc::new(Cell::new(false));
            let done = drained.clone();
            let model = Model(Rc::new(move |ctx, (_, observer, _)| {
                let done = done.clone();
                Box::pin(async move {
                    let result = ObserverClient::new(observer.object, ctx)?
                        .emit(ModelEvent::Delta("retained".into()))
                        .await?;
                    assert!(result.is_err());
                    tokio::time::sleep(std::time::Duration::from_millis(5))
                        .await;
                    done.set(true);
                    Ok(result)
                })
            }));
            let sink = Events(Rc::new(|_, event| {
                Box::pin(async move {
                    if matches!(event, Event::Delta { .. }) {
                        return Ok(Err(CallFailure::kernel(
                            FailureKind::Provider,
                            "event_sink",
                            "事件通道失败",
                        )));
                    }
                    Ok(Ok(()))
                })
            }));
            let harness = Harness::new(
                ExecutionId("event-failure".into()),
                |ctx| turn(ctx, model, vec![], false),
                sink,
            )
            .await;
            let Outcome::Failed(error) = harness.run().await else {
                panic!("事件失败应保留显式错误");
            };
            assert_eq!(error.code, "event_sink");
            assert!(drained.get());
            let facts = harness.facts();
            let FactBody::ModelCompleted(model) = &facts[1].body else {
                panic!("缺少模型完成事实");
            };
            assert_eq!(model.message.text, "retained");
            harness.close().await;
        })
        .await;
}
