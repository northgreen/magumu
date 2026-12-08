use composition_compat::Data;
use composition_compat::portable::{CallContext, ServiceRef};
use composition_host::Application;
use magumu_agent::content::{Call, ToolOutput};
use magumu_agent::facts::FactBody;
use magumu_agent::model::ToolDefinition;
use magumu_agent::model::{Finish, ModelEvent, Request, Thinking};
use magumu_agent::*;
use std::cell::Cell;
use std::rc::Rc;

#[tokio::test]
async fn progress_failure_cancels_and_drains_all_accepted_tools() {
    tokio::task::LocalSet::new()
        .run_until(check_tool_drain())
        .await;
}
async fn check_tool_drain() {
    let app = Application::new();
    app.start().await.unwrap();
    let owner = app.scope("tool-drain.test", vec![]).await.unwrap();
    let ctx =
        CallContext::local(owner.context(), owner.context(), app.executor());
    let drained = Rc::new(Cell::new(0usize));
    let accepted = Rc::new(Cell::new(0usize));
    let done = drained.clone();
    let started = accepted.clone();
    let executor = ToolExecutor(Rc::new(move |ctx, (_, call, _)| {
        let done = done.clone();
        let started = started.clone();
        Box::pin(async move {
            let prepared =
                PreparedCall(Rc::new(move |ctx, (events, control)| {
                    let (done, call) = (done.clone(), call.clone());
                    started.set(started.get() + 1);
                    Box::pin(async move {
                        let cancellation = control.subscribe(&ctx).await?;
                        let result =
                            EventsClient::new(events.object, ctx.clone())?
                                .publish(Event::Progress {
                                    invocation: call.id,
                                    message: "working".into(),
                                })
                                .await?;
                        assert!(cancellation.wait().await?);
                        cancellation.release().await?;
                        tokio::time::sleep(std::time::Duration::from_millis(5))
                            .await;
                        done.set(done.get() + 1);
                        match result {
                            Err(error) => Ok(Err(error)),
                            Ok(()) => Ok(Ok(ToolOutput {
                                value: Data::Null,
                                content: vec![],
                            })),
                        }
                    })
                }));
            Ok(Ok(ServiceRef::new(ctx.publish(Rc::new(prepared))?)?))
        })
    }));
    let definition = ToolDefinition {
        name: "draining".into(),
        description: String::new(),
        input_schema: Data::Null,
    };
    let binding = ToolBinding {
        definition: definition.clone(),
        generation: "generation".into(),
        serial: false,
        executor: ServiceRef::new(ctx.publish(Rc::new(executor)).unwrap())
            .unwrap(),
    };
    let calls: Vec<_> = (0..3)
        .map(|id| Call {
            id: InvocationId(format!("drain-{id}")),
            tool: "draining".into(),
            arguments: Data::Null,
        })
        .collect();
    let expected = calls.clone();
    let model = Model(Rc::new(move |ctx, (_, observer, _)| {
        let calls = calls.clone();
        Box::pin(async move {
            let observer = ObserverClient::new(observer.object, ctx)?;
            for call in calls {
                if let Err(error) =
                    observer.emit(ModelEvent::Call(call)).await?
                {
                    return Ok(Err(error));
                }
            }
            observer.emit(ModelEvent::Finish(Finish::tool_use())).await
        })
    }));
    let turn = PreparedTurn {
        request: Request {
            id: "drain-request".into(),
            messages: vec![],
            tools: vec![definition],
            thinking: Thinking::Off,
            output_limit: None,
            cache_key: None,
        },
        model: ServiceRef::new(ctx.publish(Rc::new(model)).unwrap()).unwrap(),
        tools: vec![binding],
        serial: false,
    };
    let execution = ExecutionId("tool-drain".into());
    let memory = MemorySession::new(execution.clone(), turn);
    let (turns, facts) = memory.publish(&ctx, &owner).await.unwrap();
    let events = Events(Rc::new(|_, event| {
        Box::pin(async move {
            if matches!(event, Event::Progress { .. }) {
                return Ok(Err(CallFailure::kernel(
                    FailureKind::Provider,
                    "progress_failed",
                    "进度通道失败",
                )));
            }
            Ok(Ok(()))
        })
    }));
    let events =
        ServiceRef::new(ctx.publish(Rc::new(events)).unwrap()).unwrap();
    let signal =
        ServiceRef::new(ctx.publish(Rc::new(Signal::default())).unwrap())
            .unwrap();
    let object = ctx.publish(Rc::new(Loop::new(app.clone()))).unwrap();
    let outcome = LoopClient::new(object, ctx)
        .unwrap()
        .run(
            Input { execution },
            Services {
                turns,
                facts,
                events,
            },
            Control { signal },
        )
        .await
        .unwrap();
    let Outcome::Failed(error) = outcome else {
        panic!("进度失败应传播");
    };
    assert_eq!(error.code, "progress_failed");
    let facts = memory.snapshot();
    let FactBody::ToolBatchCompleted(batch) = &facts[2].body else {
        panic!("工具批次应完整配对");
    };
    assert_eq!(batch.calls, expected);
    assert_eq!(batch.replies.len(), expected.len());
    assert!(drained.get() >= 1);
    assert_eq!(drained.get(), accepted.get());
    for (call, reply) in expected.iter().zip(&batch.replies) {
        assert_eq!(call.id, reply.invocation);
        assert!(reply.output.is_err());
    }
    assert!(matches!(facts.last().unwrap().body, FactBody::Drained(_)));
    owner.close().await.unwrap();
    app.shutdown().await.unwrap();
    assert_eq!(app.executor().live_endpoints(), 0);
}
