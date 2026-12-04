//! 主域服务经 portable 回调驱动工作域内核，并验证真实排空。
mod support;

use composition_compat::component_interface;
use composition_compat::portable::{CallContext, CallEffect, ServiceRef};
use composition_compat::{Effect, Result, Value, WorkerPool, WorkerSettings};
use magumu_agent::facts::FactBody;
use magumu_agent::*;
use std::cell::Cell;
use std::rc::Rc;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use support::*;

#[tokio::test]
async fn main_domain_constructor_preserves_stopped_execution() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let harness = Harness::new(
                ExecutionId("main-domain-stopped".into()),
                |ctx| {
                    turn(
                        ctx,
                        scripted_model(vec![], "unused".into()),
                        vec![],
                        false,
                    )
                },
                quiet_events(),
            )
            .await;
            harness.signal.stop.cancel();
            assert_eq!(harness.run().await, Outcome::Stopped);
            assert!(matches!(
                harness.facts().last().unwrap().body,
                FactBody::Drained(Outcome::Stopped)
            ));
            harness.close().await;
        })
        .await;
}

#[test]
fn admission_errors_keep_explicit_codes_across_kernel_boundary() {
    let busy = CallFailure::managed(composition_compat::Error::Busy);
    assert_eq!(busy.domain, "composition.compat");
    assert_eq!(busy.code, "busy");
    assert_eq!(busy.kind, FailureKind::Provider);
    let payload =
        CallFailure::managed(composition_compat::Error::PayloadTooLarge);
    assert_eq!(payload.code, "payload_too_large");
    assert_eq!(payload.kind, FailureKind::Contract);
}

struct Lease(Rc<Cell<bool>>);

#[component_interface(
    namespace = "kernel.worker.test",
    name = "lease",
    version = 1,
    portable
)]
impl Lease {
    pub fn acquire(&self) -> Result<CallEffect<()>> {
        self.0.set(true);
        let live = self.0.clone();
        let owner = std::thread::current().id();
        Ok(CallEffect::new(
            (),
            Box::new(move |_| {
                Box::pin(async move {
                    assert_eq!(std::thread::current().id(), owner);
                    tokio::task::yield_now().await;
                    live.set(false);
                    Ok(())
                })
            }),
        ))
    }
}

#[tokio::test]
async fn worker_kernel_calls_main_services_and_drains_receipts() {
    tokio::task::LocalSet::new()
        .run_until(async {
            tokio::time::timeout(
                std::time::Duration::from_secs(15),
                check_worker(),
            )
            .await
            .expect("跨线程内核调用或排空超时");
        })
        .await;
}

async fn check_worker() {
    let main_thread = std::thread::current().id();
    let live = Rc::new(Cell::new(false));
    let trace = Trace::default();
    let events_seen = Rc::new(Cell::new(0));
    let seen = events_seen.clone();
    let events = Events(Rc::new(move |_, _| {
        assert_eq!(std::thread::current().id(), main_thread);
        seen.set(seen.get() + 1);
        Box::pin(async { Ok(Ok(())) })
    }));
    let mut harness = Harness::new(
        ExecutionId("worker-kernel".into()),
        |ctx| {
            let lease = ctx.publish(Rc::new(Lease(live.clone()))).unwrap();
            let scripted = scripted_model(calls(2), "工作域回调".into()).0;
            let model = Model(Rc::new(move |ctx, arguments| {
                assert_eq!(std::thread::current().id(), main_thread);
                let lease = lease.clone();
                let scripted = scripted.clone();
                Box::pin(async move {
                    LeaseClient::new(lease, ctx.clone())?.acquire().await?;
                    scripted(ctx, arguments).await
                })
            }));
            let binding = trace.binding(ctx, false, vec![1; 2], vec![false; 2]);
            turn(ctx, model, vec![binding], false)
        },
        events,
    )
    .await;
    let record = harness.services.facts.clone();
    let confirm = record.clone();
    let observed = live.clone();
    let completed = trace.completed.clone();
    let facts = Facts {
        record: Rc::new(move |ctx, fact| {
            assert_eq!(std::thread::current().id(), main_thread);
            if matches!(fact.body, FactBody::ModelCompleted(_)) {
                assert!(!observed.get(), "模型事实应晚于主域 undo");
            }
            if matches!(fact.body, FactBody::Drained(_)) {
                assert!(!observed.get());
                assert_eq!(completed.get(), 2);
            }
            let record = record.clone();
            Box::pin(async move {
                FactsClient::new(record.object, ctx)?.record(fact).await
            })
        }),
        confirm: Rc::new(move |ctx, sequence| {
            assert_eq!(std::thread::current().id(), main_thread);
            let confirm = confirm.clone();
            Box::pin(async move {
                FactsClient::new(confirm.object, ctx)?
                    .confirm(sequence)
                    .await
            })
        }),
    };
    harness.services.facts =
        ServiceRef::new(harness.context.publish(Rc::new(facts)).unwrap())
            .unwrap();
    let mut pool = WorkerPool::start(WorkerSettings {
        workers: 1,
        ..WorkerSettings::default()
    })
    .await
    .unwrap();
    let domain = pool.domains().next().unwrap().clone();
    let worker_thread = domain.thread_id();
    assert_ne!(worker_thread, main_thread);
    let handle = harness.application.execution_handle().unwrap();
    let parent = harness.owner.context();
    let services = harness.services.clone();
    let control = harness.control.clone();
    let input = harness.input.clone();
    let undone = Arc::new(AtomicBool::new(false));
    let undo = undone.clone();
    harness
        .owner
        .context()
        .execute(domain.dispatcher(), move |executor| {
            Box::pin(async move {
                assert_eq!(std::thread::current().id(), worker_thread);
                let host = handle.local(executor.clone());
                let owner =
                    host.scope_in(&parent, "kernel.worker", vec![]).await?;
                let ctx = CallContext::local(
                    owner.context(),
                    owner.context(),
                    executor.clone(),
                );
                let object = ctx.publish(Rc::new(Loop::in_domain(host)))?;
                let outcome = LoopClient::new(object, ctx)?
                    .run(input, services, control)
                    .await?;
                assert_eq!(outcome, Outcome::Completed);
                owner.close().await?;
                assert_eq!(executor.live_endpoints(), 0);
                Ok(Effect::new(
                    Value::Null,
                    Box::new(move |_| {
                        Box::pin(async move {
                            assert_eq!(
                                std::thread::current().id(),
                                worker_thread
                            );
                            undo.store(true, Ordering::Release);
                            Ok(())
                        })
                    }),
                ))
            })
        })
        .await
        .unwrap();
    assert!(!undone.load(Ordering::Acquire));
    assert_eq!(trace.completed.get(), 2);
    assert!(events_seen.get() > 0);
    assert!(matches!(
        harness.facts().last().unwrap().body,
        FactBody::Drained(Outcome::Completed),
    ));
    let app = harness.application.clone();
    harness.owner.clone().close().await.unwrap();
    let state = app.status().await.unwrap();
    assert_eq!(state.fibers.len(), 1, "仅应用根可保留到关闭阶段");
    assert!(state.get(harness.owner.id()).is_none());
    assert!(state.fibers.iter().all(|fiber| fiber.parent.is_none()));
    assert!(undone.load(Ordering::Acquire));
    harness.close().await;
    assert!(undone.load(Ordering::Acquire));
    assert!(matches!(
        app.status().await,
        Err(composition_compat::Error::Core(
            composition_core::Error::RuntimeClosed
        ))
    ));
    pool.close().await.unwrap();
    assert_eq!(pool.domains().len(), 0);
}
