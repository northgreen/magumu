//! 审批类来源与工具准备等待通过受管订阅被唤醒，并真实排空。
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
async fn cancellation_reaches_source_and_prepare_waits() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for source_wait in [true, false] {
                tokio::time::timeout(
                    std::time::Duration::from_secs(3),
                    check(source_wait),
                )
                .await
                .unwrap();
            }
        })
        .await;
}
async fn check(source_wait: bool) {
    let app = Application::new();
    app.start().await.unwrap();
    let owner = app.scope("admission.test", vec![]).await.unwrap();
    let ctx =
        CallContext::local(owner.context(), owner.context(), app.executor());
    let started = Rc::new(tokio::sync::Notify::new());
    let drained = Rc::new(Cell::new(false));
    let executed = Rc::new(Cell::new(false));
    let ready = started.clone();
    let done = drained.clone();
    let ran = executed.clone();
    let executor = ToolExecutor(Rc::new(move |ctx, (_, _, control)| {
        let (ready, done, ran) = (ready.clone(), done.clone(), ran.clone());
        Box::pin(async move {
            if !source_wait {
                drain_wait(&ctx, &control, ready, done).await?;
                return Ok(Err(CallFailure::cancelled()));
            }
            let prepared = PreparedCall(Rc::new(move |_, _| {
                ran.set(true);
                Box::pin(async {
                    Ok(Ok(ToolOutput {
                        value: Data::Null,
                        content: vec![],
                    }))
                })
            }));
            Ok(Ok(ServiceRef::new(ctx.publish(Rc::new(prepared))?)?))
        })
    }));
    let definition = ToolDefinition {
        name: "waiting".into(),
        description: String::new(),
        input_schema: Data::Null,
    };
    let binding = ToolBinding {
        definition: definition.clone(),
        generation: "waiting-generation".into(),
        serial: false,
        executor: ServiceRef::new(ctx.publish(Rc::new(executor)).unwrap())
            .unwrap(),
    };
    let model = Model(Rc::new(|ctx, (_, observer, _)| {
        Box::pin(async move {
            let observer = ObserverClient::new(observer.object, ctx)?;
            if let Err(error) = observer
                .emit(ModelEvent::Call(Call {
                    id: InvocationId("waiting-call".into()),
                    tool: "waiting".into(),
                    arguments: Data::Null,
                }))
                .await?
            {
                return Ok(Err(error));
            }
            observer.emit(ModelEvent::Finish(Finish::tool_use())).await
        })
    }));
    let execution = ExecutionId(format!("admission-{source_wait}"));
    let memory = MemorySession::new(
        execution.clone(),
        PreparedTurn {
            request: Request {
                id: "admission".into(),
                messages: vec![],
                tools: vec![definition],
                thinking: Thinking::Off,
                output_limit: None,
                cache_key: None,
            },
            model: ServiceRef::new(ctx.publish(Rc::new(model)).unwrap())
                .unwrap(),
            tools: vec![binding],
            serial: false,
        },
    );
    let (turns, facts) = memory.publish(&ctx, &owner).await.unwrap();
    let turns = if source_wait {
        let ready = started.clone();
        let done = drained.clone();
        let source = TurnSource(Rc::new(move |ctx, (_, control)| {
            let (ready, done) = (ready.clone(), done.clone());
            Box::pin(async move {
                drain_wait(&ctx, &control, ready, done).await?;
                Ok(Err(CallFailure::cancelled()))
            })
        }));
        ServiceRef::new(ctx.publish(Rc::new(source)).unwrap()).unwrap()
    } else {
        turns
    };
    let signal = Rc::new(Signal::default());
    let control = Control {
        signal: ServiceRef::new(ctx.publish(signal.clone()).unwrap()).unwrap(),
    };
    let events = Events(Rc::new(|_, _| Box::pin(async { Ok(Ok(())) })));
    let services = Services {
        turns,
        facts,
        events: ServiceRef::new(ctx.publish(Rc::new(events)).unwrap()).unwrap(),
    };
    let object = ctx.publish(Rc::new(Loop::new(app.clone()))).unwrap();
    let client = LoopClient::new(object, ctx).unwrap();
    let run = client.run(Input { execution }, services, control);
    let cancel = async {
        started.notified().await;
        signal.cancel.cancel();
    };
    let (outcome, ()) = tokio::join!(run, cancel);
    assert_eq!(outcome.unwrap(), Outcome::Cancelled);
    assert!(drained.get());
    assert!(!executed.get());
    let facts = memory.snapshot();
    if source_wait {
        assert_eq!(facts.len(), 1);
    } else {
        let FactBody::ToolBatchCompleted(batch) = &facts[2].body else {
            panic!("准备取消必须保留调用配对");
        };
        assert_eq!(batch.replies.len(), 1);
        assert_eq!(
            batch.replies[0].output.as_ref().unwrap_err().kind,
            FailureKind::Cancelled
        );
    }
    assert!(matches!(facts.last().unwrap().body, FactBody::Drained(_)));
    owner.close().await.unwrap();
    app.shutdown().await.unwrap();
    assert_eq!(app.executor().live_endpoints(), 0);
}
async fn drain_wait(
    ctx: &CallContext,
    control: &Control,
    ready: Rc<tokio::sync::Notify>,
    done: Rc<Cell<bool>>,
) -> composition_compat::Result<()> {
    let cancellation = control.subscribe(ctx).await?;
    ready.notify_one();
    assert!(cancellation.wait().await?);
    cancellation.release().await?;
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    done.set(true);
    Ok(())
}
#[tokio::test]
async fn normal_completion_releases_accepted_cancel_wait() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = Application::new();
            app.start().await.unwrap();
            let owner = app.scope("cancel.release", vec![]).await.unwrap();
            let ctx = CallContext::local(
                owner.context(),
                owner.context(),
                app.executor(),
            );
            let control = Control {
                signal: ServiceRef::new(
                    ctx.publish(Rc::new(Signal::default())).unwrap(),
                )
                .unwrap(),
            };
            let subscription = control.subscribe(&ctx).await.unwrap();
            let (result, release) =
                tokio::join!(subscription.wait(), subscription.release());
            assert!(!result.unwrap());
            release.unwrap();
            owner.close().await.unwrap();
            app.shutdown().await.unwrap();
        })
        .await;
}
