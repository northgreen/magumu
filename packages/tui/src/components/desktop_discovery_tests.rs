//! 发现门保留在途通知，真实受管派发验证共享会话和服务重绑。
use super::*;
use composition_compat::{ExportObject, GuestContext, component_interface};
use composition_host::Application;
use magumu_run_controller::{DemoModel, Journal, Model, Tools};
use std::{
    cell::Cell, collections::BTreeMap, future::Future, pin::Pin, task::Poll,
    time::Duration,
};
use tokio::sync::{Notify, watch};

#[path = "desktop_input_latency_tests.rs"]
mod input_latency_tests;
#[path = "desktop_input_quit_tests.rs"]
mod input_quit_tests;

struct Fixture {
    app: Application,
    client: Client,
    desktop: DesktopSession,
}
impl Fixture {
    async fn mount() -> Self {
        let app = Application::new();
        let magumu_run_controller::StartedSession {
            client,
            runtime: _runtime,
        } = magumu_run_controller::start_in_application(
            app.clone(),
            magumu_run_controller::AgentSettings::demo(),
            BTreeMap::from([(
                "demo".into(),
                Rc::new(DemoModel) as Rc<dyn Model>,
            )]),
            Tools::in_application(app.clone()),
            Journal::memory(),
            Snapshot::default(),
        )
        .unwrap();
        let desktop = DesktopSession::mount(&client, Bindings::default())
            .await
            .unwrap();
        desktop.refresh_services(false).await.unwrap();
        Self {
            app,
            client,
            desktop,
        }
    }
    fn isolated_discovery(&self) -> watch::Sender<u64> {
        let (sender, receiver) = watch::channel(0);
        let mut services = self.desktop.services.borrow_mut();
        services.discovery = receiver;
        services.refresh_pending = false;
        sender
    }
    async fn close(self) {
        self.desktop.close().await.unwrap();
        self.client.shutdown().await.unwrap();
        self.app.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn discovery_gate_keeps_changes_during_refresh_and_pending_failures() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let fixture = Fixture::mount().await;
            let changes = fixture.isolated_discovery();
            let services = &fixture.desktop.services;
            assert!(!services.borrow_mut().begin_refresh(false, false));
            changes.send(1).unwrap();
            assert!(services.borrow_mut().begin_refresh(false, false));
            assert!(!services.borrow().discovery.has_changed().unwrap());
            // 模拟权威查询挂起期间再次发布；完成仅清pending。
            changes.send(2).unwrap();
            services.borrow_mut().refresh_pending = false;
            assert!(services.borrow_mut().begin_refresh(false, false));
            assert_eq!(*services.borrow().discovery.borrow(), 2);
            // 失败没有完成标记，即使通知已读也要再次刷新。
            assert!(services.borrow_mut().begin_refresh(false, false));
            services.borrow_mut().refresh_pending = false;
            assert!(!services.borrow_mut().begin_refresh(false, false));
            assert!(services.borrow_mut().begin_refresh(true, false));
            services.borrow_mut().refresh_pending = false;
            assert!(services.borrow_mut().begin_refresh(false, true));
            services.borrow_mut().refresh_pending = false;
            drop(changes);
            assert!(services.borrow_mut().begin_refresh(false, false));
            fixture.close().await;
        })
        .await;
}

#[tokio::test]
async fn stable_graph_dispatch_inspect_and_snapshot_share_live_services() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let fixture = Fixture::mount().await;
            let desktop = fixture.desktop.clone();
            let scope = desktop.services.borrow().scope.context().identity();
            for text in ["首次输入", "后续输入", "跨克隆输入"] {
                desktop
                    .dispatch(InputAction::Notice(text.into()))
                    .await
                    .unwrap();
                assert_eq!(fixture.desktop.state.borrow().message, text);
                desktop.inspect().await.unwrap();
                assert_eq!(
                    desktop.services.borrow().scope.context().identity(),
                    scope
                );
                assert!(
                    !desktop.services.borrow().discovery.has_changed().unwrap()
                );
                assert!(
                    !desktop.services.borrow_mut().begin_refresh(false, false)
                );
            }
            desktop
                .apply_prepared_snapshot(Snapshot::default())
                .await
                .unwrap();
            assert_eq!(
                fixture.desktop.services.borrow().scope.context().identity(),
                scope
            );
            assert!(fixture.client.snapshot().await.unwrap().runs.is_empty());
            fixture.close().await;
        })
        .await;
}

#[derive(Default)]
struct Probe {
    failure: Cell<u8>,
    calls: Cell<usize>,
    key_calls: Cell<usize>,
    clock: RefCell<Option<watch::Receiver<u64>>>,
    deadline: Cell<u64>,
    entered: Notify,
}
struct ProbeInput {
    probe: Rc<Probe>,
    control: super::super::control::ControlClient,
}
#[component_interface(namespace = "ui", name = "input", version = 2)]
impl ProbeInput {
    pub async fn dispatch(
        &self,
        caller: GuestContext,
        action: InputAction,
    ) -> composition_compat::Result<Result<InputReply>> {
        self.probe.calls.set(self.probe.calls.get() + 1);
        if matches!(&action, InputAction::Key(_)) {
            self.probe.key_calls.set(self.probe.key_calls.get() + 1);
        }
        self.probe.entered.notify_one();
        let clock = self.probe.clock.borrow().clone();
        if let Some(mut clock) = clock {
            while *clock.borrow_and_update() < self.probe.deadline.get() {
                clock.changed().await.map_err(|error| {
                    composition_compat::Error::InvalidOperation(
                        error.to_string(),
                    )
                })?;
            }
        }
        let error = match self.probe.failure.replace(0) {
            1 => Some(composition_core::Error::StaleActivation),
            2 => Some(composition_core::Error::TargetChanged),
            3 => {
                return Err(composition_compat::Error::InvalidOperation(
                    "probe input failed".into(),
                ));
            }
            _ => None,
        };
        if let Some(error) = error {
            return Err(composition_compat::Error::Core(error));
        }
        self.control.in_context(caller).dispatch(action).await
    }
}
async fn replace_input(fixture: &Fixture, probe: Rc<Probe>) {
    let old = fixture.app.provider(INPUT).await.unwrap().unwrap();
    fixture.app.retire(old.fiber).await.unwrap();
    install_probe(fixture, probe).await;
}
async fn install_probe(fixture: &Fixture, probe: Rc<Probe>) {
    assert_eq!(ProbeInput::contract(), super::super::input::contract());
    fixture
        .app
        .provide_with(
            super::super::input::contract(),
            vec![super::super::control::INTERFACE.into()],
            move |owner, executor| {
                let probe = probe.clone();
                Box::pin(async move {
                    let object = owner
                        .require_object(super::super::control::INTERFACE)
                        .await?;
                    let control = super::super::control::ControlClient::new(
                        object,
                        owner.clone(),
                    )?;
                    Rc::new(ProbeInput { probe, control })
                        .export(&executor, owner)
                })
            },
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn graph_change_rebinds_actual_dispatch_for_every_session_clone() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let fixture = Fixture::mount().await;
            let clone = fixture.desktop.clone();
            let old = clone.services.borrow().scope.context().identity();
            let probe = Rc::new(Probe::default());
            replace_input(&fixture, probe.clone()).await;
            assert!(clone.services.borrow().discovery.has_changed().unwrap());
            clone
                .dispatch(InputAction::Notice("新服务接收输入".into()))
                .await
                .unwrap();
            assert_eq!(
                fixture.desktop.state.borrow().message,
                "新服务接收输入"
            );
            let current = clone.services.borrow().scope.context().identity();
            assert_ne!(old, current);
            assert_eq!(
                fixture.desktop.services.borrow().scope.context().identity(),
                current
            );
            fixture
                .desktop
                .dispatch(InputAction::Notice("共享新绑定".into()))
                .await
                .unwrap();
            assert_eq!(clone.state.borrow().message, "共享新绑定");
            assert_eq!(probe.calls.get(), 2);
            fixture.close().await;
        })
        .await;
}

#[tokio::test]
async fn stale_errors_force_authoritative_rebind_even_with_a_clean_watch() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let fixture = Fixture::mount().await;
            let probe = Rc::new(Probe::default());
            replace_input(&fixture, probe.clone()).await;
            fixture.desktop.refresh_services(false).await.unwrap();
            let _changes = fixture.isolated_discovery();
            for failure in [1, 2] {
                let old = fixture
                    .desktop
                    .services
                    .borrow()
                    .scope
                    .context()
                    .identity();
                // 保留可调用旧客户端，模拟缺少图通知的陈旧身份缓存。
                fixture.desktop.services.borrow_mut().providers = (None, None);
                probe.failure.set(failure);
                fixture
                    .desktop
                    .dispatch(InputAction::Notice(format!("重试{failure}")))
                    .await
                    .unwrap();
                assert_eq!(
                    fixture.desktop.state.borrow().message,
                    format!("重试{failure}")
                );
                assert_ne!(
                    fixture
                        .desktop
                        .services
                        .borrow()
                        .scope
                        .context()
                        .identity(),
                    old
                );
                assert!(!fixture.desktop.services.borrow().refresh_pending);
            }
            assert_eq!(probe.calls.get(), 4);
            fixture.close().await;
        })
        .await;
}

#[tokio::test]
async fn interrupted_rebind_retries_without_another_discovery_notification() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let fixture = Fixture::mount().await;
            let old = fixture.app.provider(INPUT).await.unwrap().unwrap();
            fixture.app.retire(old.fiber).await.unwrap();
            let changes = fixture.isolated_discovery();
            changes.send(1).unwrap();
            // 缺席服务可能立即报错或等待激活；两条路径都须保留pending。
            let result = tokio::time::timeout(
                Duration::from_millis(30),
                fixture.desktop.refresh_services(false),
            )
            .await;
            assert!(!matches!(result, Ok(Ok(()))));
            assert!(fixture.desktop.services.borrow().refresh_pending);
            assert!(
                !fixture
                    .desktop
                    .services
                    .borrow()
                    .discovery
                    .has_changed()
                    .unwrap()
            );
            let probe = Rc::new(Probe::default());
            install_probe(&fixture, probe.clone()).await;
            fixture
                .desktop
                .dispatch(InputAction::Notice("失败后恢复输入".into()))
                .await
                .unwrap();
            assert_eq!(
                fixture.desktop.state.borrow().message,
                "失败后恢复输入"
            );
            assert_eq!(probe.calls.get(), 1);
            assert!(!fixture.desktop.services.borrow().refresh_pending);
            fixture.close().await;
        })
        .await;
}

#[tokio::test]
async fn closed_session_rejects_cached_dispatch() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let fixture = Fixture::mount().await;
            let clone = fixture.desktop.clone();
            fixture.desktop.close().await.unwrap();
            let result = clone
                .dispatch(InputAction::Notice("关闭后的输入".into()))
                .await;
            assert!(matches!(result, Err(Error::Protocol(_))));
            assert_ne!(clone.state.borrow().message, "关闭后的输入");
            fixture.client.shutdown().await.unwrap();
            fixture.app.shutdown().await.unwrap();
        })
        .await;
}

#[derive(Default)]
struct CleanupBarrier {
    entered: Notify,
    release: Notify,
    cleaned: Cell<bool>,
}
async fn queue_retiring_scope(
    fixture: &Fixture,
) -> (
    composition_core::FiberId,
    composition_core::FiberId,
    Rc<CleanupBarrier>,
) {
    let scope = fixture
        .app
        .scope_in(&fixture.desktop.root.context(), "retiring-input", vec![])
        .await
        .unwrap();
    let barrier = Rc::new(CleanupBarrier::default());
    let captured = barrier.clone();
    let assembly = composition_host::PreparedAssembly::native(
        composition_compat::Definition {
            name: "input-cleanup-barrier".into(),
            backend: "native".into(),
            source: String::new(),
            inject: vec![],
            provide: vec![],
        },
        &fixture.app.interfaces(),
        move |_, _| {
            let barrier = captured.clone();
            Box::pin(async move {
                Ok(composition_compat::Effect::new(
                    composition_compat::Value::Null,
                    Box::new(move |_| {
                        Box::pin(async move {
                            barrier.entered.notify_one();
                            barrier.release.notified().await;
                            barrier.cleaned.set(true);
                            Ok(())
                        })
                    }),
                ))
            })
        },
    )
    .unwrap();
    let child = fixture
        .app
        .install_prepared_in(&scope.context(), assembly)
        .await
        .unwrap();
    let id = scope.id();
    let mut services = fixture.desktop.services.borrow_mut();
    services.retiring.push(scope);
    services.refresh_pending = true;
    (id, child.component, barrier)
}

async fn assert_pending<T>(mut future: Pin<&mut impl Future<Output = T>>) {
    std::future::poll_fn(|cx| {
        assert!(future.as_mut().poll(cx).is_pending());
        Poll::Ready(())
    })
    .await;
}

async fn verify_cleanup_serialization(cancel_observer: bool) {
    let fixture = Fixture::mount().await;
    let (old, child, barrier) = queue_retiring_scope(&fixture).await;
    let clone = fixture.desktop.clone();
    let mut first = Box::pin(fixture.desktop.refresh_services(false));
    // 真实组件清理已进入屏障，A正在持锁等待core排空。
    tokio::select! {
        biased;
        result = &mut first => panic!("清理屏障尚未放行：{result:?}"),
        () = barrier.entered.notified() => {}
    }
    let mut second =
        Box::pin(clone.dispatch(InputAction::Notice("清理完成后派发".into())));
    assert_pending(second.as_mut()).await;
    assert!(clone.refresh.try_lock().is_err());
    assert!(clone.services.borrow().refresh_pending);
    assert_eq!(clone.services.borrow().retiring.len(), 1);
    assert_ne!(clone.state.borrow().message, "清理完成后派发");

    if cancel_observer {
        // 取消仅释放A的观察和锁；B接过同一待退Scope继续真实等待。
        drop(first);
        assert_pending(second.as_mut()).await;
        assert!(clone.refresh.try_lock().is_err());
        assert_eq!(clone.services.borrow().retiring[0].id(), old);
        assert!(clone.services.borrow().refresh_pending);
        assert!(!barrier.cleaned.get());
        assert_ne!(clone.state.borrow().message, "清理完成后派发");
        assert!(fixture.app.status().await.unwrap().get(old).is_some());
        barrier.release.notify_one();
        second.await.unwrap();
    } else {
        assert!(fixture.app.status().await.unwrap().get(old).is_some());
        barrier.release.notify_one();
        let (refreshed, dispatched) = tokio::join!(first, second);
        refreshed.unwrap();
        dispatched.unwrap();
    }
    assert!(barrier.cleaned.get());
    assert_eq!(clone.state.borrow().message, "清理完成后派发");
    assert!(clone.services.borrow().retiring.is_empty());
    assert!(!clone.services.borrow().refresh_pending);
    let status = fixture.app.status().await.unwrap();
    assert!(status.get(old).is_none());
    assert!(status.get(child).is_none());
    fixture.close().await;
}

#[tokio::test]
async fn clone_dispatch_waits_for_real_retiring_scope_cleanup() {
    tokio::task::LocalSet::new()
        .run_until(async {
            tokio::time::timeout(
                Duration::from_secs(3),
                verify_cleanup_serialization(false),
            )
            .await
            .expect("真实清理放行后，两个克隆应完成刷新与派发");
        })
        .await;
}

#[tokio::test]
async fn cancelled_refresh_keeps_cleanup_for_the_next_session_clone() {
    tokio::task::LocalSet::new()
        .run_until(async {
            tokio::time::timeout(
                Duration::from_secs(3),
                verify_cleanup_serialization(true),
            )
            .await
            .expect("取消观察后，下一克隆应继续等待真实清理完成");
        })
        .await;
}
