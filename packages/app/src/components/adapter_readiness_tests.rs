//! 真实Application/core切换后，以闸门验证局部模型就绪与异步进度。
use super::*;
use composition_core::{
    Activation, BindingId, BoxFuture, Component, ComponentSpec, Context,
    DiscoveryChange, Effect, Key, Operation, RealmId, Step, View,
};
use std::{
    future::Future,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    task::Poll,
};
use tokio::sync::{Notify, Semaphore};

const ADAPTER: Key<u64> = Key::new("app.readiness.adapter");
const MODEL: Key<u64> = Key::new("app.readiness.model");

struct Read;
impl Operation<u64> for Read {
    type Output = u64;
    type Metadata = ();

    fn execute(
        self,
        value: &u64,
        _: (),
    ) -> BoxFuture<'_, composition_core::Result<Effect<u64>>> {
        Box::pin(async move { Ok(Effect::read(*value)) })
    }
}

struct Adapter(u64);
impl Activation for Adapter {
    fn next(
        &mut self,
        context: Context,
    ) -> BoxFuture<'_, composition_core::Result<Step>> {
        Box::pin(async move {
            context.provide(ADAPTER, self.0).await?;
            Ok(Step::done())
        })
    }
}

#[derive(Clone)]
struct Gate {
    entered: Arc<Notify>,
    release: Arc<Semaphore>,
    activations: Arc<AtomicUsize>,
    fail: bool,
}
struct Model {
    gate: Gate,
    rebuilding: bool,
}
impl Activation for Model {
    fn next(
        &mut self,
        context: Context,
    ) -> BoxFuture<'_, composition_core::Result<Step>> {
        Box::pin(async move {
            let value = context.call(ADAPTER, Read).await?;
            if self.rebuilding {
                self.gate.entered.notify_one();
                self.gate.release.acquire().await.unwrap().forget();
                if self.gate.fail {
                    return Err(composition_core::Error::ActivationFailed(
                        "模型导出闸门失败".into(),
                    ));
                }
            }
            context.provide(MODEL, value).await?;
            Ok(Step::done())
        })
    }
}

struct Scenario {
    app: Application,
    client: Client,
    gate: Gate,
    previous: BindingId,
    candidate: BindingId,
}
impl Scenario {
    async fn new(fail: bool) -> Self {
        let app = Application::new();
        app.start().await.unwrap();
        let client = start_in_application(
            app.clone(),
            magumu_run_controller::AgentSettings::demo(),
            Models::new(),
            Tools::in_application(app.clone()),
            Journal::memory(),
            Snapshot::default(),
        )
        .unwrap()
        .client;
        client.snapshot().await.unwrap();
        app.mount(adapter(1), View::default()).await.unwrap();
        let gate = Gate {
            entered: Arc::new(Notify::new()),
            release: Arc::new(Semaphore::new(0)),
            activations: Arc::new(AtomicUsize::new(0)),
            fail,
        };
        let factory = gate.clone();
        let model = Component::new(
            "provider.model",
            ComponentSpec::new().inject(ADAPTER).provide(MODEL),
            move || Model {
                gate: factory.clone(),
                rebuilding: factory.activations.fetch_add(1, Ordering::SeqCst)
                    > 0,
            },
        );
        app.mount(model, View::default()).await.unwrap();
        let previous = app
            .runtime()
            .provider(MODEL.service(), View::default())
            .await
            .unwrap()
            .unwrap();
        let candidate = replace(&app, 2).await;
        gate.entered.notified().await;
        Self {
            app,
            client,
            gate,
            previous,
            candidate,
        }
    }

    async fn close(self) {
        self.client.shutdown().await.unwrap();
        self.app.shutdown().await.unwrap();
        assert_eq!(self.app.executor().live_endpoints(), 0);
    }
}

fn adapter(value: u64) -> Component {
    Component::new(
        "adapter",
        ComponentSpec::new().provide(ADAPTER),
        move || Adapter(value),
    )
}

async fn replace(app: &Application, value: u64) -> BindingId {
    let runtime = app.runtime();
    let old = runtime
        .provider(ADAPTER.service(), View::default())
        .await
        .unwrap()
        .unwrap();
    let staging = View::default()
        .isolate_service(ADAPTER.service(), RealmId::new())
        .stage_publication(vec![old]);
    app.mount(adapter(value), staging.clone()).await.unwrap();
    let candidate = runtime
        .provider(ADAPTER.service(), staging)
        .await
        .unwrap()
        .unwrap();
    let revision = runtime.discovery_revision().await.unwrap();
    runtime
        .cutover(
            revision,
            vec![DiscoveryChange {
                key: ADAPTER.service(),
                expected: Some(old),
                candidate,
                view: View::default(),
            }],
        )
        .await
        .unwrap();
    candidate
}

#[tokio::test]
async fn readiness_waits_for_model_export_and_yields_until_new_binding() {
    tokio::task::LocalSet::new()
        .run_until(bounded(ready_scenario()))
        .await;
}

async fn bounded(work: impl Future<Output = ()>) {
    tokio::time::timeout(std::time::Duration::from_secs(10), work)
        .await
        .expect("局部就绪回归超时");
}

async fn ready_scenario() {
    let scenario = Scenario::new(false).await;
    let dependents = vec![("provider/model".into(), scenario.previous)];
    {
        let ready = adapters::wait_dependents(
            &scenario.app,
            ADAPTER.service(),
            scenario.candidate.fiber,
            &dependents,
        );
        tokio::pin!(ready);
        // 闸门已进入，显式轮询等待者确认尚未完成，期间普通任务继续执行。
        assert!(
            std::future::poll_fn(|cx| {
                Poll::Ready(ready.as_mut().poll(cx).is_pending())
            })
            .await
        );
        let progress = tokio::task::spawn_local(async { 2026 });
        tokio::select! {
            biased;
            result = &mut ready => {
                panic!("导出闸门释放前已完成等待：{result:?}");
            }
            observed = async {
                let observed = progress.await.unwrap();
                let snapshot = scenario.client.snapshot().await.unwrap();
                assert!(snapshot.runs.is_empty());
                scenario.app.status().await.unwrap();
                observed
            } => {
                assert_eq!(observed, 2026);
            }
        }
        assert!(
            std::future::poll_fn(|cx| {
                Poll::Ready(ready.as_mut().poll(cx).is_pending())
            })
            .await
        );

        scenario.gate.release.add_permits(1);
        ready.await.unwrap();
    }
    let snapshot = scenario.app.status().await.unwrap();
    let model = snapshot.get(scenario.previous.fiber).unwrap();
    assert!(model.epoch > scenario.previous.epoch);
    assert!(
        model
            .dependencies
            .contains(&(ADAPTER.service(), scenario.candidate))
    );
    // 下一次受管请求直接读取新模型，激活过程没有额外业务Run。
    let calls = Arc::new(AtomicUsize::new(0));
    let request = calls.clone();
    scenario
        .app
        .mount(
            Component::new(
                "next.request",
                ComponentSpec::new().inject(MODEL),
                move || Request(request.clone()),
            ),
            View::default(),
        )
        .await
        .unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(scenario.gate.activations.load(Ordering::SeqCst), 2);
    assert!(scenario.client.snapshot().await.unwrap().runs.is_empty());
    scenario.close().await;
}

struct Request(Arc<AtomicUsize>);
impl Activation for Request {
    fn next(
        &mut self,
        context: Context,
    ) -> BoxFuture<'_, composition_core::Result<Step>> {
        Box::pin(async move {
            assert_eq!(context.call(MODEL, Read).await?, 2);
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(Step::done())
        })
    }
}

#[tokio::test]
async fn readiness_reports_failed_model_export() {
    tokio::task::LocalSet::new()
        .run_until(bounded(async {
            let scenario = Scenario::new(true).await;
            scenario.gate.release.add_permits(1);
            let error = adapters::wait_dependents(
                &scenario.app,
                ADAPTER.service(),
                scenario.candidate.fiber,
                &[("provider/model".into(), scenario.previous)],
            )
            .await
            .unwrap_err();
            assert!(matches!(error, Error::Protocol(_)));
            assert!(error.to_string().contains("Failed"));
            assert!(error.to_string().contains("provider/model"));
            assert!(scenario.client.snapshot().await.unwrap().runs.is_empty());
            scenario.close().await;
        }))
        .await;
}

#[tokio::test]
async fn readiness_rejects_a_superseded_adapter_candidate() {
    tokio::task::LocalSet::new()
        .run_until(bounded(async {
            let scenario = Scenario::new(false).await;
            replace(&scenario.app, 3).await;
            let error = adapters::wait_dependents(
                &scenario.app,
                ADAPTER.service(),
                scenario.candidate.fiber,
                &[("provider/model".into(), scenario.previous)],
            )
            .await
            .unwrap_err();
            assert!(matches!(error, Error::Protocol(_)));
            // 新一轮切换可能已将本次候选标为退役。
            let text = error.to_string();
            assert!(
                text.contains("替换")
                    || text.contains("retired=true")
                    || text.contains("Removed")
            );
            scenario.gate.release.add_permits(2);
            scenario.close().await;
        }))
        .await;
}

#[tokio::test]
async fn readiness_reports_a_retired_model() {
    tokio::task::LocalSet::new()
        .run_until(bounded(async {
            let scenario = Scenario::new(false).await;
            scenario
                .app
                .runtime()
                .retire(scenario.previous.fiber)
                .await
                .unwrap();
            let error = adapters::wait_dependents(
                &scenario.app,
                ADAPTER.service(),
                scenario.candidate.fiber,
                &[("provider/model".into(), scenario.previous)],
            )
            .await
            .unwrap_err();
            assert!(matches!(error, Error::Protocol(_)));
            assert!(error.to_string().contains("retired=true"));
            scenario.gate.release.add_permits(1);
            scenario.close().await;
        }))
        .await;
}
