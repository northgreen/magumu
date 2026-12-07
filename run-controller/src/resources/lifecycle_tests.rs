//! 实际退役组件与监控任务：观测停止、Scope回收和Faulted责任保留。
use super::*;
use composition_compat::{ExportObject, ObjectRef};
use std::{
    cell::{Cell, RefCell},
    num::NonZeroU64,
    rc::Rc,
    sync::Arc,
    time::Duration,
};

struct Probe {
    calls: Rc<Cell<usize>>,
    fail: bool,
}
#[composition_compat::component_interface(
    namespace = "agent",
    name = "resource_observer",
    version = 1
)]
impl Probe {
    pub fn changed(
        &self,
        _revision: u64,
        _active: bool,
        _status: Status,
    ) -> composition_compat::Result<()> {
        self.calls.set(self.calls.get() + 1);
        if self.fail {
            return Err(composition_compat::Error::InvalidOperation(
                "测试观察端故障".into(),
            ));
        }
        Ok(())
    }
}
#[tokio::test(flavor = "current_thread")]
async fn retiring_provider_drains_owned_monitor_and_releases_real_scopes() {
    tokio::task::LocalSet::new()
        .run_until(scenario(false))
        .await;
}
#[tokio::test(flavor = "current_thread")]
async fn failed_monitor_makes_retirement_faulted_and_keeps_responsibility() {
    tokio::task::LocalSet::new().run_until(scenario(true)).await;
}
async fn scenario(fail: bool) {
    let root = tempfile::tempdir().unwrap();
    let application = crate::Application::new();
    application.start().await.unwrap();
    let config = ResourceSettings {
        task_disk_bytes: NonZeroU64::new(4096).unwrap(),
        filesystem_floor_bytes: NonZeroU64::new(1).unwrap(),
        scan_interval_ms: NonZeroU64::new(100).unwrap(),
        ..Default::default()
    };
    let state = Rc::new(RefCell::new(ledger::Ledger::new(config)));
    let service = application
        .install::<ResourceBudget>(ResourceBudgetInputs {
            state: state.clone(),
            sampling: Arc::new(tokio::sync::Mutex::new(())),
            executor: application.executor(),
            lifecycle: Default::default(),
        })
        .await
        .unwrap()
        .into_service()
        .unwrap();
    let scope = application
        .scope("lifecycle-test", vec![INTERFACE.into()])
        .await
        .unwrap();
    let object = scope.require(INTERFACE).await.unwrap();
    let budget = ResourceBudgetClient::new(object, scope.context()).unwrap();
    let resource = budget
        .open(Owner {
            project: "lifecycle".into(),
            workspace: root.path().to_path_buf().into(),
            agent: 1,
            task: 1,
            run: 1,
            lease: 1,
        })
        .await
        .unwrap()
        .unwrap();
    let calls = Rc::new(Cell::new(0));
    let observer = Rc::new(Probe {
        calls: calls.clone(),
        fail,
    })
    .export(&application.executor(), scope.context())
    .unwrap();
    budget
        .start_monitor(1, ObjectRef::<ResourceObserver>::new(observer).unwrap())
        .await
        .unwrap();
    std::fs::write(root.path().join("payload"), vec![0_u8; 16384]).unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        while calls.get() == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    drop(resource);
    scope.close().await.unwrap();
    let retired = service.retire().await;
    let sampled = state.borrow().global.updated_at_ms;
    tokio::time::sleep(Duration::from_millis(350)).await;
    assert_eq!(
        state.borrow().global.updated_at_ms,
        sampled,
        "退役后真实扫描任务必须停止"
    );
    if fail {
        assert!(retired.is_err());
        assert!(state.borrow().claims[&1].reserved > 0);
        assert!(!state.borrow().claims[&1].released);
        assert!(
            application
                .status()
                .await
                .unwrap()
                .fibers
                .iter()
                .any(|fiber| fiber.error.is_some())
        );
        // Faulted是预期故障保留，测试没有把它强制清空冒充关闭成功。
    } else {
        retired.unwrap();
        assert_eq!(state.borrow().total(), 0);
        assert!(state.borrow().claims[&1].released);
        assert_eq!(state.borrow().global.disk.logical_bytes, 16384);
        application.shutdown().await.unwrap();
        assert_eq!(application.executor().live_endpoints(), 0);
    }
}
