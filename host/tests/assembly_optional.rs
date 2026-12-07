//! 可选客户端随真实激活冻结，提供者变动后先清理旧实例再重建。
use composition_compat::{
    Dependency, Effect, ExportObject, GuestContext, InterfaceId, LocalExecutor,
    Presence, Requirement, Result, Value, component_interface,
};
use composition_host::{
    Application, Component, ComponentAssembly, PreparedAssembly,
};
use proptest::prelude::*;
use std::{cell::Cell, rc::Rc};

#[derive(Component)]
struct Source {
    #[input]
    value: String,
}
#[component_interface(namespace = "optional", name = "source", version = 1)]
impl Source {
    pub fn read(&self) -> Result<String> {
        Ok(self.value.clone())
    }
}

#[derive(Clone)]
struct Observation {
    evaluations: Rc<Cell<usize>>,
    live: Rc<Cell<usize>>,
    cleaned: Rc<Cell<usize>>,
    cleanup: Option<Rc<CleanupGate>>,
}
#[derive(Default)]
struct CleanupGate {
    entered: tokio::sync::Notify,
    release: tokio::sync::Notify,
}
impl Observation {
    fn identity(&self) -> InterfaceId {
        self.evaluations.set(self.evaluations.get() + 1);
        Source::interface_id()
    }
}

#[derive(Component)]
#[component(initialize = initialize)]
struct Optional {
    #[inject(identity = inputs.observation.identity())]
    source: Option<SourceClient>,
    #[input]
    observation: Observation,
}
#[component_interface(namespace = "optional", name = "consumer", version = 1)]
impl Optional {
    pub async fn read(&self, caller: GuestContext) -> Result<Option<String>> {
        match &self.source {
            Some(source) => source.in_context(caller).read().await.map(Some),
            None => Ok(None),
        }
    }
}
async fn initialize(
    instance: Optional,
    owner: GuestContext,
    executor: LocalExecutor,
) -> Result<Optional> {
    let observation = instance.observation.clone();
    assert_eq!(observation.live.replace(1), 0, "旧实例须先排空");
    let acquire = executor.endpoint(move |_, _| {
        let observation = observation.clone();
        Box::pin(async move {
            Ok(Effect::new(
                Value::Null,
                Box::new(move |_| {
                    Box::pin(async move {
                        if let Some(gate) = &observation.cleanup {
                            gate.entered.notify_one();
                            gate.release.notified().await;
                        }
                        assert_eq!(observation.live.replace(0), 1);
                        observation.cleaned.set(observation.cleaned.get() + 1);
                        Ok(())
                    })
                }),
            ))
        })
    })?;
    owner.invoke(acquire, Value::Null).await?;
    Ok(instance)
}

async fn read(app: &Application) -> Option<String> {
    let name = Optional::interface_id().key();
    let scope = app.scope_root("observe", vec![name.clone()]).await.unwrap();
    let client = OptionalClient::new(
        scope.require(&name).await.unwrap(),
        scope.context(),
    )
    .unwrap();
    let value = client.read().await.unwrap();
    scope.close().await.unwrap();
    value
}

async fn transition(value: String) {
    let app = Application::new();
    app.start().await.unwrap();
    let observation = Observation {
        evaluations: Rc::new(Cell::new(0)),
        live: Rc::new(Cell::new(0)),
        cleaned: Rc::new(Cell::new(0)),
        cleanup: None,
    };
    let prepared = Optional::prepare(OptionalInputs {
        observation: observation.clone(),
    })
    .unwrap();
    assert_eq!(prepared.dependencies()[0].presence, Presence::Optional);
    let installed = app.install_prepared(prepared).await.unwrap();
    assert_eq!(read(&app).await, None);
    let source = app
        .install::<Source>(SourceInputs {
            value: value.clone(),
        })
        .await
        .unwrap();
    app.runtime().settle().await.unwrap();
    assert_eq!(read(&app).await, Some(value));
    assert_eq!(observation.cleaned.get(), 1);
    source.retire().await.unwrap();
    app.runtime().settle().await.unwrap();
    assert_eq!(read(&app).await, None);
    assert_eq!(observation.cleaned.get(), 2);
    assert_eq!(observation.evaluations.get(), 1);
    installed.retire().await.unwrap();
    assert_eq!(observation.live.get(), 0);
    app.shutdown().await.unwrap();
    assert_eq!(app.executor().live_endpoints(), 0);
}

#[tokio::test]
async fn shutdown_waits_for_optional_instance_inflight_cleanup() {
    use std::{future::Future, task::Poll};
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = Application::new();
            app.start().await.unwrap();
            let gate = Rc::new(CleanupGate::default());
            let observation = Observation {
                evaluations: Rc::new(Cell::new(0)),
                live: Rc::new(Cell::new(0)),
                cleaned: Rc::new(Cell::new(0)),
                cleanup: Some(gate.clone()),
            };
            app.install::<Optional>(OptionalInputs {
                observation: observation.clone(),
            })
            .await
            .unwrap();
            assert_eq!(read(&app).await, None);
            let mut shutdown = Box::pin(app.shutdown());
            tokio::select! {
                _ = gate.entered.notified() => {}
                result = &mut shutdown => panic!("提前关闭：{result:?}"),
            }
            std::future::poll_fn(|cx| {
                assert!(shutdown.as_mut().poll(cx).is_pending());
                Poll::Ready(())
            })
            .await;
            assert_eq!(observation.live.get(), 1);
            assert_eq!(observation.cleaned.get(), 0);
            gate.release.notify_one();
            shutdown.await.unwrap();
            assert_eq!(observation.live.get(), 0);
            assert_eq!(observation.cleaned.get(), 1);
            assert_eq!(app.executor().live_endpoints(), 0);
        })
        .await;
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(8))]
    #[test]
    fn optional_tracks_absence_arrival_and_revocation(value in ".{0,32}") {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all().build().unwrap();
        runtime.block_on(tokio::task::LocalSet::new().run_until(transition(value)));
    }

    #[test]
    fn required_presence_wins_in_both_orders(reverse in any::<bool>()) {
        let contract = Dependency::<SourceClient>::new().unwrap()
            .contract().clone();
        let mut dependencies = vec![
            Requirement::optional(contract.clone()),
            Requirement::required(contract),
        ];
        if reverse { dependencies.reverse(); }
        let prepared = PreparedAssembly::new(
            vec![Optional::contract()], dependencies,
            |_, _| Box::pin(async { Ok(Vec::new()) }),
        ).unwrap();
        prop_assert_eq!(prepared.dependencies().len(), 1);
        prop_assert_eq!(prepared.dependencies()[0].presence, Presence::Required);
    }
}
