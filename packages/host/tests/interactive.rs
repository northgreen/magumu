//! 交互应用的 core/UI 专用线程在后台根同步忙时仍可完成受管按键调用。
use composition_compat::{ExportObject, Result, component_interface};
use composition_core::{
    Activation, BoxFuture, Component, ComponentSpec, Context, Step, View,
};
use composition_host::{Application, ExecutionSettings};
use std::{
    cell::RefCell,
    rc::Rc,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::ThreadId,
    time::Duration,
};

struct Exit {
    exited: Arc<AtomicBool>,
    code_released: Arc<AtomicBool>,
}
impl Drop for Exit {
    fn drop(&mut self) {
        assert!(!self.code_released.load(Ordering::Acquire));
        self.exited.store(true, Ordering::Release);
    }
}
thread_local! {
    static EXIT: RefCell<Option<Exit>> = const { RefCell::new(None) };
}
struct Code(Arc<AtomicBool>);
impl Drop for Code {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

struct KeyState;
#[component_interface(
    namespace = "interactive.test",
    name = "key_state",
    version = 1
)]
impl KeyState {
    pub fn key(&self) -> Result<String> {
        Ok(format!("{:?}", std::thread::current().id()))
    }
}
type ProbeReply = tokio::sync::oneshot::Sender<(ThreadId, String)>;
struct CoreProbe {
    send: Arc<Mutex<Option<ProbeReply>>>,
    exited: Arc<AtomicBool>,
    code_released: Arc<AtomicBool>,
}
impl Activation for CoreProbe {
    fn next(
        &mut self,
        _: Context,
    ) -> BoxFuture<'_, composition_core::Result<Step>> {
        Box::pin(async move {
            EXIT.with_borrow_mut(|slot| {
                *slot = Some(Exit {
                    exited: self.exited.clone(),
                    code_released: self.code_released.clone(),
                })
            });
            if let Some(send) = self.send.lock().unwrap().take() {
                let thread = std::thread::current();
                let _ = send.send((
                    thread.id(),
                    thread.name().unwrap_or_default().into(),
                ));
            }
            Ok(Step::done())
        })
    }
}

#[tokio::test]
async fn managed_ui_key_call_completes_while_backend_root_is_synchronously_busy()
 {
    tokio::task::LocalSet::new()
        .run_until(async {
            let backend = std::thread::current().id();
            let app = Application::new_interactive().await.unwrap();
            app.start().await.unwrap();
            let ui = app.ui_domain().await.unwrap();
            assert!(app.workers().is_none());
            app.configure_execution(ExecutionSettings {
                workers: 1,
                ..Default::default()
            })
            .await
            .unwrap();
            let core = app.control_thread_id().unwrap();
            let worker = app.workers().unwrap()[0].thread_id();
            for (left, right) in [
                (backend, core),
                (backend, ui.thread_id()),
                (backend, worker),
                (core, ui.thread_id()),
                (core, worker),
                (ui.thread_id(), worker),
            ] {
                assert_ne!(left, right);
            }
            let code_released = Arc::new(AtomicBool::new(false));
            app.retain_execution_code(Code(code_released.clone()))
                .await
                .unwrap();
            let core_exited = Arc::new(AtomicBool::new(false));
            let ui_exited = Arc::new(AtomicBool::new(false));
            let (send, receive) = tokio::sync::oneshot::channel();
            let send = Arc::new(Mutex::new(Some(send)));
            let probe_exit = core_exited.clone();
            let probe_code = code_released.clone();
            let probe = Component::new(
                "core.thread.probe",
                ComponentSpec::new(),
                move || CoreProbe {
                    send: send.clone(),
                    exited: probe_exit.clone(),
                    code_released: probe_code.clone(),
                },
            );
            app.mount(probe, View::default()).await.unwrap();
            assert_eq!(receive.await.unwrap(), (core, "magumu-core".into()));
            let local_exit = ui_exited.clone();
            let local_code = code_released.clone();
            ui.run(move |local| {
                Box::pin(async move {
                    assert_eq!(
                        std::thread::current().name(),
                        Some("magumu-ui")
                    );
                    assert_eq!(local.control_thread_id(), Some(core));
                    EXIT.with_borrow_mut(|slot| {
                        *slot = Some(Exit {
                            exited: local_exit,
                            code_released: local_code,
                        })
                    });
                    local
                        .provide(KeyState::contract(), |owner, executor| {
                            Box::pin(async move {
                                Rc::new(KeyState).export(&executor, owner)
                            })
                        })
                        .await?;
                    Ok(())
                })
            })
            .await
            .unwrap();
            let expected_ui = ui.thread_id();
            let (entered, ready) = tokio::sync::oneshot::channel();
            let (trigger, wait) = tokio::sync::oneshot::channel();
            let (send, response) = std::sync::mpsc::sync_channel(1);
            let request = tokio::task::spawn_local(async move {
                ui.run(move |local| {
                    Box::pin(async move {
                        let caller = local
                            .scope_root(
                                "ui.key.consumer",
                                vec![KeyState::interface_id().key()],
                            )
                            .await?;
                        let object = caller
                            .require(&KeyState::interface_id().key())
                            .await?;
                        entered.send(()).unwrap();
                        wait.await.unwrap();
                        // 在后台根同步闸门期间，经原 Object.invoke/core 回执链执行按键服务。
                        let value = object
                            .invoke(&caller.context(), "key", vec![])
                            .await?;
                        send.send(value.string()?.to_owned()).unwrap();
                        caller.close().await
                    })
                })
                .await
            });
            ready.await.unwrap();
            trigger.send(()).unwrap();
            let observed =
                response.recv_timeout(Duration::from_secs(2)).unwrap();
            assert_eq!(observed, format!("{expected_ui:?}"));
            request.await.unwrap().unwrap();
            assert!(!core_exited.load(Ordering::Acquire));
            assert!(!ui_exited.load(Ordering::Acquire));
            app.shutdown().await.unwrap();
            assert!(core_exited.load(Ordering::Acquire));
            assert!(ui_exited.load(Ordering::Acquire));
            assert!(code_released.load(Ordering::Acquire));
        })
        .await;
}

#[tokio::test]
async fn ordinary_application_keeps_its_original_local_core() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = Application::new();
            assert_eq!(app.control_thread_id(), None);
            app.start().await.unwrap();
            app.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn initialized_domain_runs_in_localset_and_joins_before_code_release() {
    use composition_compat::{WorkerPool, WorkerSettings};
    let exited = Arc::new(AtomicBool::new(false));
    let code_released = Arc::new(AtomicBool::new(false));
    let exit_callback = Arc::new(AtomicBool::new(false));
    let observed_exit = exited.clone();
    let observed_code = code_released.clone();
    let observed_callback = exit_callback.clone();
    let (mut pool, (owner, name, completion)) = WorkerPool::start_initialized(
        WorkerSettings {
            workers: 1,
            ..Default::default()
        },
        "host-init-test",
        move |_| {
            EXIT.with_borrow_mut(|slot| {
                *slot = Some(Exit {
                    exited: observed_exit,
                    code_released: observed_code,
                })
            });
            let (send, receive) = tokio::sync::oneshot::channel();
            let local = Rc::new(std::cell::Cell::new(0));
            tokio::task::spawn_local(async move {
                local.set(1);
                let _ = send.send(local.get());
            });
            let thread = std::thread::current();
            Ok((
                thread.id(),
                thread.name().unwrap_or_default().to_owned(),
                receive,
            ))
        },
        move || {
            observed_callback.store(true, Ordering::Release);
        },
    )
    .await
    .unwrap();
    assert_eq!(pool.domains().next().unwrap().thread_id(), owner);
    assert_ne!(owner, std::thread::current().id());
    assert_eq!(name, "host-init-test");
    assert_eq!(completion.await.unwrap(), 1);
    pool.keep_alive(Code(code_released.clone()));
    pool.close().await.unwrap();
    assert!(exited.load(Ordering::Acquire));
    assert!(exit_callback.load(Ordering::Acquire));
    assert!(code_released.load(Ordering::Acquire));
}

#[tokio::test]
async fn initialized_domain_preserves_startup_error_and_rejects_multiple_workers()
 {
    use composition_compat::{Error, WorkerPool, WorkerSettings};
    let exited = Arc::new(AtomicBool::new(false));
    let observed = exited.clone();
    let result = WorkerPool::start_initialized::<()>(
        WorkerSettings {
            workers: 1,
            ..Default::default()
        },
        "host-init-failure",
        |_| Err(Error::Script("injected initialization error".into())),
        move || {
            observed.store(true, Ordering::Release);
        },
    )
    .await;
    assert!(
        matches!(result, Err(Error::Script(message)) if message == "injected initialization error")
    );
    assert!(exited.load(Ordering::Acquire));
    let result = WorkerPool::start_initialized::<()>(
        WorkerSettings {
            workers: 2,
            ..Default::default()
        },
        "invalid-init-test",
        |_| {
            panic!(
                "invalid worker count must be rejected before initialization"
            )
        },
        || {},
    )
    .await;
    assert!(matches!(result, Err(Error::InvalidDefinition(_))));
}
