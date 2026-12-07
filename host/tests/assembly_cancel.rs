//! 安装等待后代时取消，只请求回收；真实清理完成或Faulted均可观察。
use composition_compat::{Definition, Effect, Error, Result, Value};
use composition_core::{FiberId, FiberState};
use composition_host::{Application, PreparedAssembly};
use std::{cell::RefCell, future::Future, rc::Rc, time::Duration};
use tokio::sync::Notify;

#[derive(Clone, Default)]
struct Probe {
    entered: Rc<Notify>,
    release: Rc<Notify>,
    cleaned: Rc<RefCell<Vec<&'static str>>>,
    fail_cleanup: bool,
    fail_activation: bool,
    cleanup_entered: Rc<Notify>,
    cleanup_release: Rc<Notify>,
}

impl Probe {
    fn assembly(&self) -> PreparedAssembly {
        let child = node("cancel-child", self.clone(), true);
        node("cancel-root", self.clone(), false).with_children(vec![child])
    }
}

fn node(name: &'static str, probe: Probe, blocked: bool) -> PreparedAssembly {
    PreparedAssembly::native(
        Definition {
            name: name.into(),
            backend: "native".into(),
            source: String::new(),
            inject: vec![],
            provide: vec![],
        },
        &composition_compat::Interfaces::default(),
        move |_, _| Box::pin(activate(name, probe.clone(), blocked)),
    )
    .unwrap()
}

async fn activate(
    // 与快照中的诊断名一致，清理时据此核对真实节点。
    name: &'static str,
    probe: Probe,
    blocked: bool,
) -> Result<Effect> {
    if blocked {
        probe.entered.notify_one();
        probe.release.notified().await;
    }
    let mut effect = Effect::new(
        Value::Null,
        Box::new({
            let probe = probe.clone();
            move |_| Box::pin(cleanup(name, probe))
        }),
    );
    if blocked && probe.fail_activation {
        effect.value = Err(Error::Script("child activation rejected".into()));
    }
    Ok(effect)
}

async fn cleanup(name: &'static str, probe: Probe) -> Result<()> {
    if name == "cancel-root" && probe.fail_activation {
        probe.cleanup_entered.notify_one();
        probe.cleanup_release.notified().await;
    }
    probe.cleaned.borrow_mut().push(name);
    if probe.fail_cleanup && name == "cancel-child" {
        return Err(Error::Script("cancel child cleanup rejected".into()));
    }
    Ok(())
}

async fn bounded<T>(future: impl Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(2), future)
        .await
        .expect("受控屏障内应观察到生命周期推进")
}

// 通知证明初始化已开始；状态证明根已交出mount guard，但子仍未就绪。
async fn wait_window(app: &Application, probe: &Probe) -> (FiberId, FiberId) {
    probe.entered.notified().await;
    loop {
        let snapshot = app.status().await.unwrap();
        let root = snapshot.fibers.iter().find(|s| s.name == "cancel-root");
        let child = snapshot.fibers.iter().find(|s| s.name == "cancel-child");
        if let (Some(root), Some(child)) = (root, child)
            && root.state == FiberState::Active
        {
            assert_ne!(child.state, FiberState::Active);
            return (root.id, child.id);
        }
        tokio::task::yield_now().await;
    }
}

async fn cancel_at_window(
    app: &Application,
    probe: &Probe,
    install: impl Future<Output = Result<composition_host::InstalledComponent>>,
) -> (FiberId, FiberId) {
    let mut install = Box::pin(install);
    let ids = tokio::select! {
        result = &mut install => {
            panic!("子初始化未放行时安装不得返回: {:?}", result.err());
        }
        ids = bounded(wait_window(app, probe)) => ids,
    };
    // 根Active通知可先于mount的观察者推进；再poll确保进入后代等待。
    std::future::poll_fn(|cx| {
        assert!(install.as_mut().poll(cx).is_pending());
        std::task::Poll::Ready(())
    })
    .await;
    drop(install);
    probe.release.notify_one();
    ids
}

async fn assert_removed(app: &Application, ids: (FiberId, FiberId)) {
    bounded(async {
        loop {
            let snapshot = app.status().await.unwrap();
            if snapshot.get(ids.0).is_none() && snapshot.get(ids.1).is_none() {
                return;
            }
            tokio::task::yield_now().await;
        }
    })
    .await;
}

async fn verify_cancel(in_parent: bool, fail_cleanup: bool) {
    let app = Application::new();
    app.start().await.unwrap();
    let parent = app.scope_root("cancel-parent", vec![]).await.unwrap();
    let baseline = app.executor().live_endpoints();
    let probe = Probe {
        fail_cleanup,
        ..Probe::default()
    };
    let prepared = probe.assembly();
    let context = parent.context();
    let ids = if in_parent {
        let install = app.install_prepared_in(&context, prepared);
        cancel_at_window(&app, &probe, install).await
    } else {
        cancel_at_window(&app, &probe, app.install_prepared(prepared)).await
    };
    if fail_cleanup {
        verify_faulted_cancel(&app, &probe, ids, baseline).await;
        return;
    }
    assert_removed(&app, ids).await;
    assert_eq!(
        app.status().await.unwrap().get(parent.id()).unwrap().state,
        FiberState::Active,
        "取消安装不能清理调用方父域",
    );
    let mut cleaned = probe.cleaned.borrow().clone();
    cleaned.sort_unstable();
    assert_eq!(cleaned, ["cancel-child", "cancel-root"]);
    assert_eq!(app.executor().live_endpoints(), baseline);
    parent.close().await.unwrap();
    app.shutdown().await.unwrap();
    assert_eq!(app.executor().live_endpoints(), 0);
}

/// 清理失败保留树和明确错误；shutdown不能伪造回收成功。
async fn verify_faulted_cancel(
    app: &Application,
    probe: &Probe,
    ids: (FiberId, FiberId),
    baseline: usize,
) {
    bounded(async {
        loop {
            let snapshot = app.status().await.unwrap();
            if let Some(child) = snapshot.get(ids.1)
                && child.state == FiberState::Faulted
            {
                assert!(child.failed_effect.is_some());
                assert!(matches!(
                    child.error.as_deref(),
                    Some(composition_core::Error::CleanupFailed(message))
                        if message.contains("cancel child cleanup rejected")
                ));
                assert!(snapshot.get(ids.0).is_some());
                return;
            }
            tokio::task::yield_now().await;
        }
    })
    .await;
    assert!(probe.cleaned.borrow().contains(&"cancel-child"));
    assert!(matches!(
        app.shutdown().await,
        Err(Error::Core(composition_core::Error::Faulted(_)))
    ));
    assert!(app.executor().live_endpoints() > baseline);
}

#[tokio::test]
async fn install_prepared_cancel_after_root_active_reclaims_tree() {
    tokio::task::LocalSet::new()
        .run_until(verify_cancel(false, false))
        .await;
}

#[tokio::test]
async fn install_prepared_in_cancel_after_root_active_reclaims_tree() {
    tokio::task::LocalSet::new()
        .run_until(verify_cancel(true, false))
        .await;
}

#[tokio::test]
async fn cancelled_install_keeps_failed_child_cleanup_faulted() {
    tokio::task::LocalSet::new()
        .run_until(verify_cancel(true, true))
        .await;
}

#[tokio::test]
async fn cancelling_explicit_error_cleanup_still_requests_tree_removal() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = Application::new();
            app.start().await.unwrap();
            let probe = Probe {
                fail_activation: true,
                ..Probe::default()
            };
            let baseline = app.executor().live_endpoints();
            let mut install = Box::pin(app.install_prepared(probe.assembly()));
            let ids = tokio::select! {
                result = &mut install => {
                    panic!("子初始化尚未放行: {:?}", result.err());
                }
                ids = bounded(wait_window(&app, &probe)) => ids,
            };
            probe.release.notify_one();
            tokio::select! {
                result = &mut install => {
                    panic!("显式清理尚未放行: {:?}", result.err());
                }
                () = bounded(probe.cleanup_entered.notified()) => {}
            }
            assert!(app.status().await.unwrap().get(ids.0).is_some());
            drop(install);
            probe.cleanup_release.notify_one();
            assert_removed(&app, ids).await;
            let mut cleaned = probe.cleaned.borrow().clone();
            cleaned.sort_unstable();
            assert_eq!(cleaned, ["cancel-child", "cancel-root"]);
            assert_eq!(app.executor().live_endpoints(), baseline);
            app.shutdown().await.unwrap();
        })
        .await;
}

mod graph {
    use super::*;
    use composition_compat::{
        ComponentValue, Data, GuestContext, Object, Shape,
        assembly::{AssemblyDefinition, AssemblyFactory, AssemblyInstance},
        language,
    };
    use std::collections::BTreeMap;

    fn node(name: &str, children: Vec<AssemblyInstance>) -> AssemblyDefinition {
        AssemblyDefinition {
            name: name.into(),
            factory: AssemblyFactory {
                backend: "cancel-probe".into(),
                version: 2,
                source: String::new(),
                backend_options: Data::Map(BTreeMap::new()),
                limits: language::Limits::tool(),
            },
            input: Shape::Null,
            types: BTreeMap::new(),
            requires: vec![],
            provides: vec![],
            children,
        }
    }

    async fn backend_call(
        app: Application,
        owner: GuestContext,
        probe: Probe,
        method: String,
        args: Vec<Value>,
    ) -> Result<Effect> {
        if method == "describe" {
            return Ok(Effect::read(
                language::Description {
                    name: "cancel-probe".into(),
                    limits: language::Limits::tool().required(),
                    options: language::OptionsSchema::Record(BTreeMap::new()),
                }
                .into_value()?,
            ));
        }
        assert_eq!(method, "prepare");
        let request = language::Prepare::from_value(args[0].clone())?;
        let child = request.name == "cancel-child";
        let name = if child { "cancel-child" } else { "cancel-root" };
        let factory = Object::export(
            &app.executor(),
            owner,
            language::factory_contract(),
            move |_, _, _| Box::pin(activate(name, probe.clone(), child)),
        )?;
        Ok(Effect::read(Value::Object(factory)))
    }

    async fn verify_graph_cancel() {
        let app = Application::new();
        app.start().await.unwrap();
        let probe = Probe::default();
        let (application, backend_probe) = (app.clone(), probe.clone());
        let backend = app
            .provide(
                language::contract("cancel-probe", 2),
                move |owner, executor| {
                    Box::pin(export_backend(
                        application.clone(),
                        backend_probe.clone(),
                        owner,
                        executor,
                    ))
                },
            )
            .await
            .unwrap();
        let parent = app.scope_root("graph-parent", vec![]).await.unwrap();
        let baseline = app.executor().live_endpoints();
        let child = AssemblyInstance {
            definition: Box::new(node("cancel-child", vec![])),
            inputs: Value::Null,
        };
        let graph = app
            .prepare_assembly(node("cancel-root", vec![child]), Value::Null)
            .await
            .unwrap();
        let context = parent.context();
        let ids = cancel_at_window(
            &app,
            &probe,
            graph.install_in(&app, &context, app.interfaces()),
        )
        .await;
        assert_removed(&app, ids).await;
        let mut cleaned = probe.cleaned.borrow().clone();
        cleaned.sort_unstable();
        assert_eq!(cleaned, ["cancel-child", "cancel-root"]);
        drop(graph);
        // 编译工厂最后引用释放经executor队列确认，不把Drop当排空屏障。
        bounded(async {
            while app.executor().live_endpoints() != baseline {
                tokio::task::yield_now().await;
            }
        })
        .await;
        parent.close().await.unwrap();
        backend.retire().await.unwrap();
        app.shutdown().await.unwrap();
        assert_eq!(app.executor().live_endpoints(), 0);
    }

    async fn export_backend(
        app: Application,
        probe: Probe,
        owner: GuestContext,
        executor: composition_compat::LocalExecutor,
    ) -> Result<Object> {
        Object::export(
            &executor,
            owner.clone(),
            language::contract("cancel-probe", 2),
            move |_, method, args| {
                Box::pin(backend_call(
                    app.clone(),
                    owner.clone(),
                    probe.clone(),
                    method,
                    args,
                ))
            },
        )
    }

    #[tokio::test]
    async fn prepared_graph_cancel_after_root_active_reclaims_tree() {
        tokio::task::LocalSet::new()
            .run_until(verify_graph_cancel())
            .await;
    }
}
