//! 多接口装配不复制状态或core组件身份，跨Runtime父作用域在工厂运行前拒绝
use composition_compat::{
    Contract, ExportObject, GuestContext, LocalExecutor, Object, Result,
    component_interface,
};
use composition_host::{Application, Component};
use std::{cell::Cell, rc::Rc};

#[derive(Component)]
#[component(contracts=bundle_contracts(),exports=export_bundle)]
struct Counter {
    #[input]
    value: Rc<Cell<u64>>,
}
#[component_interface(namespace = "bundle", name = "read", version = 1)]
impl Counter {
    pub fn get(&self) -> Result<u64> {
        Ok(self.value.get())
    }
}
struct CounterControl {
    value: Rc<Cell<u64>>,
}
#[component_interface(namespace = "bundle", name = "control", version = 1)]
impl CounterControl {
    pub fn increment(&self) -> Result<u64> {
        self.value.set(self.value.get() + 1);
        Ok(self.value.get())
    }
}
fn bundle_contracts() -> Vec<Contract> {
    vec![Counter::contract(), CounterControl::contract()]
}
fn export_bundle(
    counter: Rc<Counter>,
    owner: GuestContext,
    executor: LocalExecutor,
) -> Result<Vec<Object>> {
    let control = Rc::new(CounterControl {
        value: counter.value.clone(),
    });
    Ok(vec![
        counter.export(&executor, owner.clone())?,
        control.export(&executor, owner)?,
    ])
}
#[tokio::test]
async fn multiple_interfaces_share_one_component_and_one_state() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = Application::new();
            app.start().await.unwrap();
            let installed = app
                .install::<Counter>(CounterInputs {
                    value: Rc::new(Cell::new(0)),
                })
                .await
                .unwrap();
            assert_eq!(installed.interfaces.len(), 2);
            let read = app.provider("bundle.read/v1").await.unwrap().unwrap();
            let write =
                app.provider("bundle.control/v1").await.unwrap().unwrap();
            assert_eq!(read, write);
            assert_eq!(read.fiber, installed.component);
            let scope = app
                .scope_root("caller", installed.interfaces.clone())
                .await
                .unwrap();
            let reader = CounterClient::new(
                scope.require("bundle.read/v1").await.unwrap(),
                scope.context(),
            )
            .unwrap();
            let writer = CounterControlClient::new(
                scope.require("bundle.control/v1").await.unwrap(),
                scope.context(),
            )
            .unwrap();
            assert_eq!(writer.increment().await.unwrap(), 1);
            assert_eq!(reader.get().await.unwrap(), 1);
            scope.close().await.unwrap();
            app.shutdown().await.unwrap();
            assert_eq!(app.executor().live_endpoints(), 0);
        })
        .await;
}
#[tokio::test]
async fn foreign_parent_is_rejected_without_creating_component_state() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let first = Application::new();
            first.start().await.unwrap();
            let second = Application::new();
            second.start().await.unwrap();
            let parent = first.scope_root("foreign", vec![]).await.unwrap();
            let result = second
                .install_in::<Counter>(
                    &parent.context(),
                    CounterInputs {
                        value: Rc::new(Cell::new(0)),
                    },
                )
                .await;
            assert!(matches!(
                result,
                Err(composition_compat::Error::InvalidDefinition(_))
            ));
            assert!(second.provider("bundle.read/v1").await.unwrap().is_none());
            parent.close().await.unwrap();
            first.shutdown().await.unwrap();
            second.shutdown().await.unwrap();
        })
        .await;
}

#[derive(Component)]
#[component(contracts=bundle_contracts(),exports_async=export_incomplete_bundle)]
struct IncompleteBundle {
    #[input]
    calls: Rc<Cell<usize>>,
}
async fn export_incomplete_bundle(
    instance: Rc<IncompleteBundle>,
    owner: GuestContext,
    executor: LocalExecutor,
) -> Result<Vec<Object>> {
    tokio::task::yield_now().await;
    instance.calls.set(instance.calls.get() + 1);
    let reader = Rc::new(Counter {
        value: Rc::new(Cell::new(0)),
    });
    Ok(vec![reader.export(&executor, owner)?])
}
#[tokio::test]
async fn incomplete_async_exports_are_rejected_and_the_failed_component_is_reclaimed()
 {
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = Application::new();
            app.start().await.unwrap();
            let calls = Rc::new(Cell::new(0));
            assert!(
                app.install::<IncompleteBundle>(IncompleteBundleInputs {
                    calls: calls.clone()
                })
                .await
                .is_err()
            );
            assert_eq!(calls.get(), 1);
            assert!(app.provider("bundle.read/v1").await.unwrap().is_none());
            assert!(app.provider("bundle.control/v1").await.unwrap().is_none());
            app.shutdown().await.unwrap();
            assert_eq!(app.executor().live_endpoints(), 0);
        })
        .await;
}
