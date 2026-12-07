//! 装配声明与激活解析共用固定绑定；真实core验证替换、父作用域和初始化失败回收
use composition_compat::{
    Dependency, ExportObject, GuestContext, InterfaceId, Result,
    component_interface,
};
use composition_host::{Application, Component, ComponentAssembly};
use std::{cell::Cell, rc::Rc};

#[derive(Component)]
struct Echo {
    #[input]
    prefix: String,
}
#[component_interface(namespace = "assembly", name = "echo", version = 1)]
impl Echo {
    pub fn echo(&self, text: String) -> Result<String> {
        Ok(format!("{}{text}", self.prefix))
    }
}
#[derive(Component)]
struct Consumer {
    #[inject]
    echo: EchoClient,
    #[input]
    suffix: String,
}
#[component_interface(namespace = "assembly", name = "consumer", version = 1)]
impl Consumer {
    pub async fn echo(
        &self,
        caller: GuestContext,
        text: String,
    ) -> Result<String> {
        self.echo
            .in_context(caller)
            .echo(format!("{text}{}", self.suffix))
            .await
    }
}
#[tokio::test]
async fn dependency_is_declared_once_and_reactivation_rebinds_without_running_methods()
 {
    tokio::task::LocalSet::new()
        .run_until(verify_reactivation())
        .await;
}
async fn verify_reactivation() {
    let app = Application::new();
    app.start().await.unwrap();
    let provider = app
        .install::<Echo>(EchoInputs {
            prefix: "A:".into(),
        })
        .await
        .unwrap();
    let prepared =
        Consumer::prepare(ConsumerInputs { suffix: "!".into() }).unwrap();
    assert_eq!(prepared.dependencies().len(), 1);
    assert_eq!(
        prepared.dependencies()[0].target.interface.key(),
        "assembly.echo/v1"
    );
    let consumer = app
        .install::<Consumer>(ConsumerInputs { suffix: "!".into() })
        .await
        .unwrap();
    let scope = app
        .scope_root("test", vec![Consumer::interface_id().key()])
        .await
        .unwrap();
    let object = scope
        .require(&Consumer::interface_id().key())
        .await
        .unwrap();
    let client = ConsumerClient::new(object, scope.context()).unwrap();
    assert_eq!(client.echo("hello".into()).await.unwrap(), "A:hello!");
    scope.close().await.unwrap();
    provider.retire().await.unwrap();
    app.install::<Echo>(EchoInputs {
        prefix: "B:".into(),
    })
    .await
    .unwrap();
    app.runtime().settle().await.unwrap();
    assert!(client.echo("old".into()).await.is_err());
    let scope = app
        .scope_root("new-test", vec![Consumer::interface_id().key()])
        .await
        .unwrap();
    let client = ConsumerClient::new(
        scope
            .require(&Consumer::interface_id().key())
            .await
            .unwrap(),
        scope.context(),
    )
    .unwrap();
    assert_eq!(client.echo("hello".into()).await.unwrap(), "B:hello!");
    scope.close().await.unwrap();
    consumer.retire().await.unwrap();
    app.shutdown().await.unwrap();
    assert_eq!(app.executor().live_endpoints(), 0);
}

#[derive(Clone)]
struct Selection {
    evaluations: Rc<Cell<usize>>,
}
impl Selection {
    fn identity(&self) -> InterfaceId {
        self.evaluations.set(self.evaluations.get() + 1);
        Echo::interface_id()
    }
}
#[derive(Component)]
struct Selected {
    #[inject(identity=inputs.selection.identity())]
    echo: EchoClient,
    #[input]
    selection: Selection,
}
#[component_interface(namespace = "assembly", name = "selected", version = 1)]
impl Selected {
    pub async fn echo(
        &self,
        caller: GuestContext,
        text: String,
    ) -> Result<String> {
        let _ = &self.selection;
        self.echo.in_context(caller).echo(text).await
    }
}
#[tokio::test]
async fn dynamic_dependency_identity_is_evaluated_only_when_preparing() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = Application::new();
            app.start().await.unwrap();
            let provider = app
                .install::<Echo>(EchoInputs {
                    prefix: String::new(),
                })
                .await
                .unwrap();
            let evaluations = Rc::new(Cell::new(0));
            let prepared = Selected::prepare(SelectedInputs {
                selection: Selection {
                    evaluations: evaluations.clone(),
                },
            })
            .unwrap();
            assert_eq!(evaluations.get(), 1);
            let parent = app.scope_root("parent", vec![]).await.unwrap();
            app.install_prepared_in(&parent.context(), prepared)
                .await
                .unwrap();
            assert_eq!(evaluations.get(), 1);
            provider.retire().await.unwrap();
            app.install::<Echo>(EchoInputs {
                prefix: "replacement:".into(),
            })
            .await
            .unwrap();
            app.runtime().settle().await.unwrap();
            let caller = app
                .scope_root(
                    "selected-caller",
                    vec![Selected::interface_id().key()],
                )
                .await
                .unwrap();
            let object = caller
                .require(&Selected::interface_id().key())
                .await
                .unwrap();
            let client = SelectedClient::new(object, caller.context()).unwrap();
            assert_eq!(
                client.echo("hello".into()).await.unwrap(),
                "replacement:hello"
            );
            assert_eq!(
                evaluations.get(),
                1,
                "重激活不能重新计算配置中的依赖身份"
            );
            caller.close().await.unwrap();
            parent.close().await.unwrap();
            app.shutdown().await.unwrap();
            assert_eq!(app.executor().live_endpoints(), 0);
        })
        .await;
}

#[derive(Component)]
#[component(initialize=fail_after_acquisition)]
struct Failing {
    #[input]
    live: Rc<Cell<usize>>,
}
#[component_interface(namespace = "assembly", name = "failing", version = 1)]
impl Failing {
    pub fn ready(&self) -> Result<()> {
        Ok(())
    }
}
async fn fail_after_acquisition(
    instance: Failing,
    owner: GuestContext,
    executor: composition_compat::LocalExecutor,
) -> Result<Failing> {
    instance.live.set(instance.live.get() + 1);
    let live = instance.live.clone();
    let endpoint = executor.endpoint(move |_, _| {
        let live = live.clone();
        Box::pin(async move {
            Ok(composition_compat::Effect::new(
                composition_compat::Value::Null,
                Box::new(move |_| {
                    Box::pin(async move {
                        live.set(live.get() - 1);
                        Ok(())
                    })
                }),
            ))
        })
    })?;
    owner
        .invoke(endpoint, composition_compat::Value::Null)
        .await?;
    Err(composition_compat::Error::Script(
        "initialization rejected".into(),
    ))
}
#[tokio::test]
async fn initialization_failure_still_releases_accepted_resources() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = Application::new();
            app.start().await.unwrap();
            let live = Rc::new(Cell::new(0));
            assert!(
                app.install::<Failing>(FailingInputs { live: live.clone() })
                    .await
                    .is_err()
            );
            app.shutdown().await.unwrap();
            assert_eq!(live.get(), 0);
            assert_eq!(app.executor().live_endpoints(), 0);
        })
        .await;
}
#[test]
fn conflicting_dependencies_and_duplicate_exports_are_rejected_before_mount() {
    let dependency = Dependency::<EchoClient>::new().unwrap();
    let good = dependency.contract().clone();
    let mut bad = good.clone();
    bad.methods.get_mut("echo").unwrap().output =
        composition_compat::Shape::Bool;
    let result = composition_host::PreparedAssembly::new(
        vec![Consumer::contract()],
        vec![
            composition_compat::Requirement {
                target: good.clone(),
                presence: composition_compat::Presence::Optional,
            },
            composition_compat::Requirement {
                target: bad,
                presence: composition_compat::Presence::Required,
            },
        ],
        |_, _| Box::pin(async { Ok(vec![]) }),
    );
    assert!(matches!(
        result,
        Err(composition_compat::Error::ContractMismatch(_))
    ));
    let result = composition_host::PreparedAssembly::new(
        vec![good.clone(), good],
        vec![],
        |_, _| Box::pin(async { Ok(vec![]) }),
    );
    assert!(result.is_err());
}

#[derive(Component)]
struct TwoReferences {
    #[inject]
    first: EchoClient,
    #[inject]
    second: EchoClient,
}
#[component_interface(namespace = "assembly", name = "two_refs", version = 1)]
impl TwoReferences {
    pub async fn join(&self, caller: GuestContext) -> Result<String> {
        let first = self
            .first
            .in_context(caller.clone())
            .echo("one".into())
            .await?;
        let second = self.second.in_context(caller).echo("two".into()).await?;
        Ok(format!("{first}/{second}"))
    }
}
#[tokio::test]
async fn repeated_fields_share_a_dependency_slot_but_both_resolve() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let prepared =
                TwoReferences::prepare(TwoReferencesInputs {}).unwrap();
            assert_eq!(prepared.dependencies().len(), 1);
            let app = Application::new();
            app.start().await.unwrap();
            app.install::<Echo>(EchoInputs {
                prefix: "ok:".into(),
            })
            .await
            .unwrap();
            app.install::<TwoReferences>(TwoReferencesInputs {})
                .await
                .unwrap();
            let scope = app
                .scope_root(
                    "two-refs",
                    vec![TwoReferences::interface_id().key()],
                )
                .await
                .unwrap();
            let client = TwoReferencesClient::new(
                scope
                    .require(&TwoReferences::interface_id().key())
                    .await
                    .unwrap(),
                scope.context(),
            )
            .unwrap();
            assert_eq!(client.join().await.unwrap(), "ok:one/ok:two");
            scope.close().await.unwrap();
            app.shutdown().await.unwrap();
            assert_eq!(app.executor().live_endpoints(), 0);
        })
        .await;
}
#[tokio::test]
async fn missing_dependency_returns_an_error_and_reclaims_the_unstarted_component()
 {
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = Application::new();
            app.start().await.unwrap();
            let result = app
                .install::<Consumer>(ConsumerInputs { suffix: "!".into() })
                .await;
            assert!(matches!(
                result,
                Err(composition_compat::Error::InvalidDefinition(message))
                    if message.contains("依赖未就绪")
            ));
            app.shutdown().await.unwrap();
            assert_eq!(app.executor().live_endpoints(), 0);
        })
        .await;
}
