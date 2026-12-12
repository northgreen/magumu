//! 应用关闭遇异步undo故障时保留真实core树、资源及worker代码租约。
//! 故障注入在子进程中运行，最终由进程退出回收；这不是生产强制清理能力。
use composition_compat::{
    Effect, Error, ExportObject, Result, Value, component_interface,
};
use composition_core::FiberState;
use composition_host::{Application, ExecutionSettings};
use std::{
    process::Command,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

const CHILD_ENV: &str = "MAGUMU_HOST_UNDO_FAULT_CHILD";
const FAILURE: &str = "injected host async undo failure";

#[test]
fn application_shutdown_fault_isolated_subprocess() {
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "application_async_undo_failure_child",
            "--nocapture",
        ])
        .env(CHILD_ENV, "1")
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            assert!(status.success(), "故障隔离子进程断言失败: {status}");
            child.wait().unwrap();
            return;
        }
        if Instant::now() >= deadline {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("故障隔离子进程超时，已kill/wait回收");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

struct Guard(Arc<AtomicUsize>);
impl Drop for Guard {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}
thread_local! {
    static UI_EXIT: std::cell::RefCell<Option<Guard>> = const { std::cell::RefCell::new(None) };
}

struct FaultingService;
#[component_interface(
    namespace = "execution.test",
    name = "faulting",
    version = 1
)]
impl FaultingService {
    pub fn ready(&self) -> Result<bool> {
        Ok(true)
    }
}

#[tokio::test]
async fn application_async_undo_failure_child() {
    if std::env::var_os(CHILD_ENV).is_none() {
        return;
    }
    tokio::task::LocalSet::new()
        .run_until(assert_application_fault())
        .await;
    // 故障线程和FnOnce失败回执故意保留；仅隔离进程结束会整体回收。
    std::process::exit(0);
}

async fn assert_application_fault() {
    let app = Application::new();
    app.start().await.unwrap();
    app.configure_execution(ExecutionSettings {
        workers: 1,
        ..ExecutionSettings::default()
    })
    .await
    .unwrap();
    let domain = app.workers().unwrap().remove(0);
    let owner_thread = domain.thread_id();
    let ui = app.ui_domain().await.unwrap();
    let ui_resource_drops = Arc::new(AtomicUsize::new(0));
    let observed_ui = ui_resource_drops.clone();
    ui.run(move |_| {
        Box::pin(async move {
            UI_EXIT.with(|slot| *slot.borrow_mut() = Some(Guard(observed_ui)));
            Ok(())
        })
    })
    .await
    .unwrap();
    let code_drops = Arc::new(AtomicUsize::new(0));
    app.retain_execution_code(Guard(code_drops.clone()))
        .await
        .unwrap();
    let resource_drops = Arc::new(AtomicUsize::new(0));
    let retained_resource = resource_drops.clone();
    let undos = Arc::new(AtomicUsize::new(0));
    let invoked = undos.clone();
    let service = app
        .provide_on(
            &domain,
            FaultingService::contract(),
            vec![],
            move |owner, executor| {
                let resource_drops = retained_resource.clone();
                let invoked = invoked.clone();
                Box::pin(async move {
                    assert_eq!(std::thread::current().id(), owner_thread);
                    let resource = Rc::new(Guard(resource_drops));
                    let retained = resource.clone();
                    // 较早资源回执须在后续清理故障后保留，保持core的LIFO语义。
                    let keep = executor.endpoint(move |_, _| {
                        let retained = retained.clone();
                        Box::pin(async move {
                            Ok(Effect::new(
                                Value::Null,
                                Box::new(move |_| {
                                    Box::pin(async move {
                                        drop(retained);
                                        Ok(())
                                    })
                                }),
                            ))
                        })
                    })?;
                    owner.invoke(keep, Value::Null).await?;
                    let cleanup = executor.endpoint(move |_, _| {
                        let resource = resource.clone();
                        let invoked = invoked.clone();
                        Box::pin(async move {
                            Ok(Effect::new(
                                Value::Null,
                                Box::new(move |context| {
                                    Box::pin(async move {
                                        assert!(context.is_cleanup());
                                        tokio::task::yield_now().await;
                                        assert_eq!(
                                            std::thread::current().id(),
                                            owner_thread
                                        );
                                        assert_eq!(
                                            resource.0.load(Ordering::SeqCst),
                                            0
                                        );
                                        invoked.fetch_add(1, Ordering::SeqCst);
                                        Err(Error::Script(FAILURE.into()))
                                    })
                                }),
                            ))
                        })
                    })?;
                    owner.invoke(cleanup, Value::Null).await?;
                    Rc::new(FaultingService).export(&executor, owner)
                })
            },
        )
        .await
        .unwrap();
    let caller = app
        .scope("fault.consumer", vec![service.interface.clone()])
        .await
        .unwrap();
    let object = caller.require(&service.interface).await.unwrap();
    assert!(
        FaultingServiceClient::new(object, caller.context())
            .unwrap()
            .ready()
            .await
            .unwrap()
    );
    caller.close().await.unwrap();

    for _ in 0..2 {
        let error = app.shutdown().await.unwrap_err();
        let Error::Core(composition_core::Error::Faulted(failure)) = &error
        else {
            panic!("应用shutdown必须保留显式Faulted错误: {error:?}");
        };
        let status = app.status().await.unwrap();
        let fault = status
            .get(service.component)
            .expect("故障服务必须留在core树");
        assert_eq!(fault.state, FiberState::Faulted);
        assert!(fault.failed_effect.is_some());
        assert!(
            matches!(fault.error.as_deref(),
            Some(composition_core::Error::CleanupFailed(message))
                if message.contains(FAILURE)),
            "故障原因必须保留: {:?}",
            fault.error
        );
        assert!(failure.get(service.component).is_some());
        assert_eq!(app.workers().unwrap().len(), 1);
        assert_eq!(app.workers().unwrap()[0].thread_id(), owner_thread);
        assert_eq!(code_drops.load(Ordering::SeqCst), 0);
        assert_eq!(resource_drops.load(Ordering::SeqCst), 0);
        assert_eq!(undos.load(Ordering::SeqCst), 1);
        // 根故障保留专用 UI 线程，其 TLS 尚未析构。
        assert_eq!(ui_resource_drops.load(Ordering::SeqCst), 0);
        eprintln!(
            "injected_fault shutdown={error:?} worker={owner_thread:?} \
            code_drops=0 resource_drops=0 undo_attempts=1"
        );
    }
}
