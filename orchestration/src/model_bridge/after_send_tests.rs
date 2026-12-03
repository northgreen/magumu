use super::service::{ProviderBindings, provider_generate};
use crate::*;
use composition_compat::portable::{CallContext, ServiceRef};
use composition_compat::{
    ExportObject, GuestContext, Object, ObjectRef, TypedEffect,
};
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{Notify, Semaphore};
use tokio_util::sync::CancellationToken;

struct ControlFault {
    inner: CallContext,
    method: &'static str,
    hits: Rc<Cell<usize>>,
}

impl composition_compat::portable::CallBackend for ControlFault {
    fn invoke(
        &self,
        capability: composition_compat::Value,
        method: String,
        arguments: Vec<composition_compat::Value>,
    ) -> composition_compat::LocalFuture<
        composition_compat::Result<composition_compat::Value>,
    > {
        let inner = self.inner.clone();
        let inject = method == self.method;
        let hits = self.hits.clone();
        Box::pin(async move {
            // Keep the real Signal/Cancellation objects and their core calls.
            // Only corrupt the compat acknowledgement after actual draining.
            let value = inner.invoke(capability, &method, arguments).await?;
            if inject {
                hits.set(hits.get() + 1);
                return Err(composition_compat::Error::InvalidOperation(
                    format!(
                        "injected cancellation {method} acknowledgement failure"
                    ),
                ));
            }
            Ok(value)
        })
    }

    fn publish(
        &self,
        contract: composition_compat::Contract,
        handler: composition_compat::portable::CallHandler,
    ) -> composition_compat::Result<composition_compat::portable::ServiceObject>
    {
        self.inner.publish_handler(contract, handler)
    }

    fn callback(
        &self,
        _handler: composition_compat::portable::CallbackHandler,
    ) -> composition_compat::Result<composition_compat::portable::Callback>
    {
        Err(composition_compat::Error::InvalidOperation(
            "callback capability is outside the Adapter bridge fixture".into(),
        ))
    }

    fn sleep(
        &self,
        milliseconds: u64,
    ) -> composition_compat::LocalFuture<composition_compat::Result<()>> {
        let inner = self.inner.clone();
        Box::pin(async move { inner.sleep(milliseconds).await })
    }
}

#[derive(Default)]
struct Probe {
    sends: Cell<usize>,
    active_attempts: Cell<usize>,
    cleanups: Cell<usize>,
    cancellation_seen: Cell<bool>,
    attempt: RefCell<Option<GuestContext>>,
    entered: Notify,
    proceed: Notify,
    cleanup_entered: Notify,
    cleanup_release: Notify,
}

struct AuditBackend {
    probe: Rc<Probe>,
    await_cancel: bool,
    fail_cleanup: bool,
}

// Same external Adapter contract as production; this is deliberately outside
// the neutral Model delegate so the actual attempt Scope and permit are used.
#[composition_compat::component_interface(
    namespace = "api",
    name = "model_client",
    version = 6
)]
impl AuditBackend {
    pub fn tokens(
        &self,
        _input: TokenInput,
    ) -> composition_compat::Result<u64> {
        Ok(1)
    }

    pub async fn generate(
        &self,
        caller: GuestContext,
        _input: ModelRequest,
        observer: ObjectRef<crate::components::model::ModelObserver>,
    ) -> composition_compat::Result<TypedEffect<Result<()>>> {
        let probe = self.probe.clone();
        probe.sends.set(probe.sends.get() + 1);
        probe.active_attempts.set(probe.active_attempts.get() + 1);
        probe.attempt.replace(Some(caller.clone()));
        probe.entered.notify_one();
        if self.await_cancel {
            crate::components::model::ModelObserverClient::new(
                observer.object,
                caller,
            )?
            .cancelled()
            .await?;
            probe.cancellation_seen.set(true);
        }
        probe.proceed.notified().await;
        let fail_cleanup = self.fail_cleanup;
        Ok(TypedEffect::new(
            Err(Error::NetworkAuditAfterSend),
            Box::new(move |cleanup| {
                Box::pin(async move {
                    assert!(cleanup.is_cleanup());
                    probe.cleanup_entered.notify_one();
                    probe.cleanup_release.notified().await;
                    probe.active_attempts.set(probe.active_attempts.get() - 1);
                    probe.cleanups.set(probe.cleanups.get() + 1);
                    if fail_cleanup {
                        return Err(
                            composition_compat::Error::InvalidOperation(
                                "injected Adapter attempt cleanup failure"
                                    .into(),
                            ),
                        );
                    }
                    Ok(())
                })
            }),
        ))
    }
}

struct AuditObserver {
    cancel: CancellationToken,
    retries: Rc<Cell<usize>>,
}

#[composition_compat::component_interface(
    namespace = "agent",
    name = "model_observer",
    version = 4
)]
impl AuditObserver {
    pub fn admit_retry(&self) -> composition_compat::Result<Result<()>> {
        self.retries.set(self.retries.get() + 1);
        Ok(Ok(()))
    }

    pub async fn cancelled(&self) -> composition_compat::Result<()> {
        self.cancel.cancelled().await;
        Ok(())
    }

    pub fn push(
        &self,
        _event: ModelEvent,
    ) -> composition_compat::Result<Result<()>> {
        panic!("AfterSend fixture must never publish a model event")
    }
}

struct Fixture {
    app: Application,
    owner: composition_host::Scope,
    context: CallContext,
    factory: ServiceRef<magumu_model::service::ProviderFactory>,
    backend: Object,
    probe: Rc<Probe>,
    slots: Arc<Semaphore>,
    retries: Rc<Cell<usize>>,
}

impl Fixture {
    async fn new(await_cancel: bool, fail_cleanup: bool) -> Self {
        let app = Application::new();
        app.start().await.unwrap();
        let slots = Arc::new(Semaphore::new(1));
        app.install::<crate::components::provider_budget::ProviderBudget>(
            crate::components::provider_budget::ProviderBudgetInputs {
                slots: RefCell::new(BTreeMap::from([(
                    "audit".into(),
                    slots.clone(),
                )])),
            },
        )
        .await
        .unwrap();
        let owner =
            app.scope("test.outer-adapter-audit", vec![]).await.unwrap();
        let context = CallContext::local(
            owner.context(),
            owner.context(),
            app.executor(),
        );
        let settings = serde_json::from_value(serde_json::json!({
            "name": "audit", "adapter": "controlled-adapter", "endpoint": "opaque",
            "max_concurrent": 1,
            "retry": {"max_attempts": 3, "transport_errors": true,
                "initial_delay_ms": 1, "max_delay_ms": 1},
            "models": [{"name": "selected", "model": "remote", "context_length": 8192}]
        }))
        .unwrap();
        let factory = magumu_model::service::ProviderFactory::new(
            settings,
            magumu_model::settings::descriptor::openai_descriptor(),
            false,
            None,
        )
        .unwrap();
        let factory =
            ServiceRef::new(context.publish(Rc::new(factory)).unwrap())
                .unwrap();
        let probe = Rc::new(Probe::default());
        let backend = Rc::new(AuditBackend {
            probe: probe.clone(),
            await_cancel,
            fail_cleanup,
        })
        .export(&app.executor(), owner.context())
        .unwrap();
        assert_eq!(
            AuditBackend::contract(),
            crate::components::adapter::client_contract(),
        );
        assert_eq!(
            AuditObserver::contract(),
            crate::components::model::observer_contract(),
        );
        Self {
            app,
            owner,
            context,
            factory,
            backend,
            probe,
            slots,
            retries: Rc::new(Cell::new(0)),
        }
    }

    fn generate(
        &self,
        cancel: CancellationToken,
    ) -> tokio::task::JoinHandle<Result<()>> {
        let observer = Rc::new(AuditObserver {
            cancel,
            retries: self.retries.clone(),
        })
        .export(&self.app.executor(), self.owner.context())
        .unwrap();
        tokio::task::spawn_local(provider_generate(
            ProviderBindings {
                context: self.context.clone(),
                caller: self.owner.context(),
                application: self.app.clone(),
                provider: "audit".into(),
                backend: self.backend.clone(),
            },
            self.factory.clone(),
            "selected".into(),
            request(),
            ObjectRef::new(observer).unwrap(),
        ))
    }

    async fn assert_drained(&self, fail_cleanup: bool) {
        assert_eq!(self.probe.active_attempts.get(), 0);
        assert_eq!(self.probe.cleanups.get(), 1);
        assert_eq!(self.slots.available_permits(), 1);
        let status = self.app.status().await.unwrap();
        assert!(
            status
                .fibers
                .iter()
                .all(|fiber| fiber.name != "provider.budget")
        );
        let attempts: Vec<_> = status
            .fibers
            .iter()
            .filter(|fiber| fiber.name == "provider.attempt")
            .collect();
        if fail_cleanup {
            // Core retains a failed undo receipt for diagnosis. Resource counts
            // must still be zero; claiming the faulted Scope disappeared would
            // contradict the real lifecycle contract.
            assert_eq!(attempts.len(), 1);
            assert_eq!(
                attempts[0].state,
                composition_core::FiberState::Faulted
            );
            assert!(attempts[0].retired);
            assert!(attempts[0].failed_effect.is_some());
            return;
        }
        assert!(attempts.is_empty());
        let attempt = self.probe.attempt.borrow().clone().unwrap();
        assert!(attempt.validate_installed().await.is_err());
    }

    async fn close(self, fail_cleanup: bool) {
        let closed = self.owner.close().await;
        let shutdown = self.app.shutdown().await;
        if fail_cleanup {
            assert!(matches!(
                closed,
                Err(composition_compat::Error::Core(
                    composition_core::Error::Faulted(_)
                ))
            ));
            assert!(matches!(
                shutdown,
                Err(composition_compat::Error::Core(
                    composition_core::Error::Faulted(_)
                ))
            ));
            return;
        }
        closed.unwrap();
        shutdown.unwrap();
        assert_eq!(self.app.executor().live_endpoints(), 0);
    }
}

fn request() -> ModelRequest {
    ModelRequest {
        audit: None,
        thinking: None,
        cache_key: None,
        messages: vec![Message::text("user", "outer Adapter AfterSend probe")],
        tools: vec![],
        output_limit: Some(128),
    }
}

async fn scenario(
    await_cancel: bool,
    fail_cleanup: bool,
    fault: Option<&'static str>,
) {
    let mut fixture = Fixture::new(await_cancel, fail_cleanup).await;
    let fault_hits = Rc::new(Cell::new(0));
    if let Some(method) = fault {
        fixture.context = CallContext::new(ControlFault {
            inner: fixture.context.clone(),
            method,
            hits: fault_hits.clone(),
        });
    }
    let cancel = CancellationToken::new();
    let call = fixture.generate(cancel.clone());
    fixture.probe.entered.notified().await;
    assert_eq!(fixture.slots.available_permits(), 0);
    assert_eq!(fixture.probe.active_attempts.get(), 1);
    if await_cancel {
        cancel.cancel();
    }
    fixture.probe.proceed.notify_one();
    fixture.probe.cleanup_entered.notified().await;
    // The accepted Adapter call has returned AfterSend, but its undo is held.
    // Returning the error must still wait for real attempt cleanup.
    assert!(!call.is_finished());
    assert_eq!(fixture.slots.available_permits(), 0);
    fixture.probe.cleanup_release.notify_one();
    assert_eq!(call.await.unwrap(), Err(Error::NetworkAuditAfterSend));
    assert_eq!(fixture.probe.cancellation_seen.get(), await_cancel);
    assert_eq!(
        fixture.probe.sends.get(),
        1,
        "AfterSend forbids retry sends"
    );
    assert_eq!(fixture.retries.get(), 0);
    assert_eq!(fault_hits.get(), usize::from(fault.is_some()));
    fixture.assert_drained(fail_cleanup).await;

    // Reuse the same ProviderFactory after draining. A cancelled next logical
    // request must neither send nor retain the application permit.
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    assert_eq!(
        fixture.generate(cancelled).await.unwrap(),
        Err(Error::Cancelled)
    );
    assert_eq!(fixture.probe.sends.get(), 1);
    fixture.assert_drained(fail_cleanup).await;
    fixture.close(fail_cleanup).await;
}

#[tokio::test]
async fn outer_adapter_after_send_survives_cancellation_and_drains_attempt() {
    tokio::task::LocalSet::new()
        .run_until(async {
            tokio::time::timeout(
                Duration::from_secs(5),
                scenario(true, false, None),
            )
            .await
            .expect("AfterSend plus cancellation must drain the real bridge");
        })
        .await;
}

#[tokio::test]
async fn outer_adapter_after_send_survives_attempt_cleanup_failure() {
    tokio::task::LocalSet::new()
        .run_until(async {
            tokio::time::timeout(
                Duration::from_secs(5),
                scenario(false, true, None),
            )
            .await
            .expect(
                "AfterSend plus cleanup failure must drain the real bridge",
            );
        })
        .await;
}

#[tokio::test]
async fn outer_adapter_after_send_survives_cancel_and_attempt_cleanup_failure()
{
    tokio::task::LocalSet::new()
        .run_until(async {
            tokio::time::timeout(
                Duration::from_secs(5),
                scenario(true, true, None),
            )
            .await
            .expect("AfterSend plus cancel and cleanup failure must drain");
        })
        .await;
}

#[tokio::test]
async fn outer_adapter_after_send_survives_subscription_release_compat_failure()
{
    tokio::task::LocalSet::new()
        .run_until(async {
            tokio::time::timeout(
                Duration::from_secs(5),
                scenario(false, false, Some("release")),
            )
            .await
            .expect(
                "AfterSend plus release failure must drain the real bridge",
            );
        })
        .await;
}

#[tokio::test]
async fn outer_adapter_after_send_survives_subscription_wait_compat_failure() {
    tokio::task::LocalSet::new()
        .run_until(async {
            tokio::time::timeout(
                Duration::from_secs(5),
                scenario(false, false, Some("wait")),
            )
            .await
            .expect("AfterSend plus wait failure must drain the real bridge");
        })
        .await;
}
