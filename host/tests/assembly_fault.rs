//! 装配层不能把清理失败的组件当作已安全卸载；状态和资源必须保持可诊断
use composition_compat::{
    Effect, Error, GuestContext, LocalExecutor, Result, Value,
    component_interface,
};
use composition_host::{Application, Component};
use std::{cell::Cell, rc::Rc};

#[derive(Component)]
#[component(initialize=acquire_faulting_resource)]
struct FaultingResource {
    #[input]
    live: Rc<Cell<usize>>,
}
#[component_interface(namespace = "assembly", name = "faulting", version = 1)]
impl FaultingResource {
    pub fn ready(&self) -> Result<()> {
        Ok(())
    }
}
async fn acquire_faulting_resource(
    instance: FaultingResource,
    owner: GuestContext,
    executor: LocalExecutor,
) -> Result<FaultingResource> {
    instance.live.set(1);
    let live = instance.live.clone();
    let cleanup = executor.endpoint(move |_, _| {
        let live = live.clone();
        Box::pin(async move {
            Ok(Effect::new(
                Value::Null,
                Box::new(move |_| Box::pin(reject_cleanup(live))),
            ))
        })
    })?;
    owner.invoke(cleanup, Value::Null).await?;
    Ok(instance)
}
async fn reject_cleanup(live: Rc<Cell<usize>>) -> Result<()> {
    assert_eq!(live.get(), 1);
    Err(Error::Script("resource cleanup rejected".into()))
}
#[tokio::test]
async fn assembled_component_keeps_faulted_state_and_does_not_claim_resource_release()
 {
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = Application::new();
            app.start().await.unwrap();
            let live = Rc::new(Cell::new(0));
            let installed = app
                .install::<FaultingResource>(FaultingResourceInputs {
                    live: live.clone(),
                })
                .await
                .unwrap();
            assert!(installed.retire().await.is_err());
            let status = app.status().await.unwrap();
            let component = status
                .get(installed.component)
                .expect("Faulted组件不得被强制移除");
            assert_eq!(component.state, composition_core::FiberState::Faulted);
            assert!(component.failed_effect.is_some());
            assert_eq!(live.get(), 1, "未能释放的资源不能伪造为归零");
            assert!(app.shutdown().await.is_err());
            assert!(
                app.executor().live_endpoints() > 0,
                "故障回执使用的代码必须保留"
            );
        })
        .await;
}
