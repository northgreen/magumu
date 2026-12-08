//! 模型事实必须晚于 core 回执逆操作的真实完成。
use composition_compat::portable::{CallContext, CallEffect, ServiceRef};
use composition_compat::{Result, component_interface};
use composition_host::Application;
use magumu_agent::facts::FactBody;
use magumu_agent::model::{Finish, ModelEvent, Request, Thinking};
use magumu_agent::*;
use std::cell::Cell;
use std::rc::Rc;

struct Lease {
    live: Rc<Cell<bool>>,
}
#[component_interface(
    namespace = "kernel.test",
    name = "lease",
    version = 1,
    portable
)]
impl Lease {
    pub fn acquire(&self) -> Result<CallEffect<()>> {
        self.live.set(true);
        let live = self.live.clone();
        Ok(CallEffect::new(
            (),
            Box::new(move |_| {
                Box::pin(async move {
                    tokio::time::sleep(std::time::Duration::from_millis(5))
                        .await;
                    live.set(false);
                    Ok(())
                })
            }),
        ))
    }
}
#[tokio::test]
async fn model_scope_is_released_before_completion_fact() {
    tokio::task::LocalSet::new().run_until(check_scope()).await;
}
async fn check_scope() {
    let app = Application::new();
    app.start().await.unwrap();
    let owner = app.scope("scoped.test", vec![]).await.unwrap();
    let ctx =
        CallContext::local(owner.context(), owner.context(), app.executor());
    let live = Rc::new(Cell::new(false));
    let lease = ctx.publish(Rc::new(Lease { live: live.clone() })).unwrap();
    let model = Model(Rc::new(move |ctx, (_, observer, _)| {
        let lease = lease.clone();
        Box::pin(async move {
            LeaseClient::new(lease, ctx.clone())?.acquire().await?;
            ObserverClient::new(observer.object, ctx)?
                .emit(ModelEvent::Finish(Finish::stop()))
                .await
        })
    }));
    let execution = ExecutionId("scope-receipt".into());
    let turn = PreparedTurn {
        request: Request {
            id: "scope-request".into(),
            messages: vec![],
            tools: vec![],
            thinking: Thinking::Off,
            output_limit: None,
            cache_key: None,
        },
        model: ServiceRef::new(ctx.publish(Rc::new(model)).unwrap()).unwrap(),
        tools: vec![],
        serial: false,
    };
    let memory = MemorySession::new(execution.clone(), turn);
    let (turns, underlying) = memory.publish(&ctx, &owner).await.unwrap();
    let record = underlying.clone();
    let confirm = underlying;
    let observed = live.clone();
    let facts = Facts {
        record: Rc::new(move |ctx, fact| {
            if matches!(fact.body, FactBody::ModelCompleted(_)) {
                assert!(!observed.get(), "模型事实必须等待 core 清理回执");
            }
            let record = record.clone();
            Box::pin(async move {
                FactsClient::new(record.object, ctx)?.record(fact).await
            })
        }),
        confirm: Rc::new(move |ctx, sequence| {
            let confirm = confirm.clone();
            Box::pin(async move {
                FactsClient::new(confirm.object, ctx)?
                    .confirm(sequence)
                    .await
            })
        }),
    };
    let facts = ServiceRef::new(ctx.publish(Rc::new(facts)).unwrap()).unwrap();
    let events = Events(Rc::new(|_, _| Box::pin(async { Ok(Ok(())) })));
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
    assert_eq!(outcome, Outcome::Completed);
    assert!(!live.get());
    owner.close().await.unwrap();
    app.shutdown().await.unwrap();
}
