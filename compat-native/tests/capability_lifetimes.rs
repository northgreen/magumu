//! 能力回传在应用持续运行时释放，不以执行器关闭掩盖实例环
use composition_compat::{
    ComponentValue, ExportObject, Value,
    portable::{CallContext, factory::ComponentModule},
};
use composition_dual_components::{
    DeploymentInputs, Echo, EchoClient, EchoInputs, GreeterInputs,
};
use composition_host::Application;
use composition_native::NativeLibrary;
use std::rc::Rc;
#[path = "dynamic/fixture.rs"]
mod fixture;
#[path = "fixtures/lifetime_service.rs"]
mod lease;

#[test]
fn rejected_delegation_after_callback_revocation_releases_online() {
    use composition_compat::{
        CapabilityGrant, Error,
        portable::{CallEffect, Callback},
    };
    use std::{
        cell::Cell,
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
    };
    let mut fixture = fixture::Fixture::new();
    let source = format!(
        "#[path={:?}] mod lease;\n\
         fn module() -> composition_native::sdk::Module {{\n\
         composition_native::sdk::Module::from_shared(\n\
         std::rc::Rc::new(lease::LeaseService::default()))\n\
         }}\ncomposition_native::export_module!(module);",
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/lifetime_service.rs"),
    );
    let (path, _) = fixture.build("revoked_return", &source);
    // SAFETY: 本地编译且只用于测试的可信模块
    let library = unsafe { NativeLibrary::open_versioned(path) }.unwrap();
    let image = library.image_path().unwrap().to_string_lossy().into_owned();
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(tokio::task::LocalSet::new().run_until(async move {
            let app = Application::new();
            app.start().await.unwrap();
            drain().await;
            let baseline = app.executor().live_endpoints();
            let native = library.clone();
            let service = app
                .provide(lease::LeaseService::contract(), move |owner, exec| {
                    let native = native.clone();
                    Box::pin(async move { native.object(&exec, owner) })
                })
                .await
                .unwrap();
            let scope = app
                .scope_root(
                    "revocation.consumer",
                    vec![lease::LeaseService::interface_id().key()],
                )
                .await
                .unwrap();
            let live = Arc::new(AtomicBool::new(true));
            let checked = live.clone();
            let grant = CapabilityGrant::checked(move || {
                if checked.load(Ordering::Acquire) {
                    Ok(())
                } else {
                    Err(Error::CapabilityRevoked)
                }
            })
            .unwrap();
            let caller = scope
                .context()
                .with_interfaces(app.interfaces().guarded(grant).unwrap());
            let client = lease::LeaseServiceClient::new(
                caller
                    .require_object(&lease::LeaseService::interface_id().key())
                    .await
                    .unwrap(),
                caller.clone(),
            )
            .unwrap();
            let nested = client.nested().await.unwrap();
            let returned = nested.callback.clone();
            drop(nested);
            let calls = Rc::new(Cell::new(0));
            let observed = calls.clone();
            let context = CallContext::local(
                caller.clone(),
                caller.clone(),
                app.executor(),
            );
            let callback = Callback::publish(&context, move |_, _| {
                observed.set(observed.get() + 1);
                live.store(false, Ordering::Release);
                let returned = returned.clone();
                Box::pin(
                    async move { Ok(CallEffect::read(returned.into_value()?)) },
                )
            })
            .unwrap();
            assert_eq!(
                client.revoke_return(callback).await,
                Err(Error::CapabilityRevoked),
            );
            assert_eq!(calls.get(), 1, "business callback is not replayed");
            drop((client, context, caller));
            scope.close().await.unwrap();
            service.retire().await.unwrap();
            drain().await;
            assert_eq!(library.live_instances(), 0, "rejected Host ID cycle");
            assert_eq!(app.executor().live_endpoints(), baseline);
            assert!(library.try_close().is_ok());
            drain().await;
            assert!(
                !images().contains(&image),
                "exclusive image retained while app runs: {image}"
            );
            eprintln!(
                "revoked return: calls=1 instances=0 \
                 endpoints={baseline} maps=0"
            );
            app.shutdown().await.unwrap();
        }));
}

#[test]
fn local_views_and_saved_nested_capabilities_match_both_deployments() {
    let mut fixture = fixture::Fixture::new();
    let source = format!(
        "#[path={:?}] mod lease;\n\
         fn module() -> composition_native::sdk::Module {{\n\
         composition_native::sdk::Module::from_shared(\n\
         std::rc::Rc::new(lease::LeaseService::default()))\n\
         }}\ncomposition_native::export_module!(module);",
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/lifetime_service.rs"),
    );
    let (path, _) = fixture.build("nested_leases", &source);
    // SAFETY: 仅加载本测试本地编译的可信薄入口
    let library = unsafe { NativeLibrary::open_versioned(path) }.unwrap();
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(tokio::task::LocalSet::new().run_until(async {
            let app = Application::new();
            app.start().await.unwrap();
            for external in [false, true] {
                let native = library.clone();
                let contract = lease::LeaseService::contract();
                let service = app
                    .provide(contract, move |owner, executor| {
                        let native = native.clone();
                        Box::pin(async move {
                            if external {
                                return native.object(&executor, owner);
                            }
                            let context = CallContext::local(
                                owner.clone(),
                                owner,
                                executor,
                            );
                            let service = lease::LeaseService::default();
                            let value =
                                context.publish(Rc::new(service))?.into_value();
                            let Value::Object(object) = value else {
                                panic!("builtin object")
                            };
                            Ok(object)
                        })
                    })
                    .await
                    .unwrap();
                let scope = app
                    .scope_root(
                        "nested.consumer",
                        vec![lease::LeaseService::interface_id().key()],
                    )
                    .await
                    .unwrap();
                let client = lease::LeaseServiceClient::new(
                    scope
                        .require(&lease::LeaseService::interface_id().key())
                        .await
                        .unwrap(),
                    scope.context(),
                )
                .unwrap();
                assert_eq!(
                    client.own_twice().await.unwrap(),
                    2,
                    "deployment external={external}"
                );
                let external_view = client.publish_saved().await.unwrap();
                drop(external_view);
                drain().await;
                assert_eq!(
                    client.recall("retained".into()).await.unwrap(),
                    ("retained".into(), 1)
                );
                client.forget().await.unwrap();
                let nested = client.nested().await.unwrap();
                client.remember(nested).await.unwrap();
                for (text, count) in [("later", 1), ("again", 2)] {
                    assert_eq!(
                        client.recall(text.into()).await.unwrap(),
                        (text.into(), count)
                    );
                }
                host_issued_nested_roundtrip(&app, &scope, &client).await;
                revoked_roundtrip(&app, &scope, &client).await;
                client.forget().await.unwrap();
                drop(client);
                scope.close().await.unwrap();
                service.retire().await.unwrap();
                drain().await;
                assert_eq!(library.live_instances(), 0);
            }
            app.shutdown().await.unwrap();
        }));
    assert!(library.try_close().is_ok());
}

async fn host_issued_nested_roundtrip(
    app: &Application,
    scope: &composition_host::Scope,
    client: &lease::LeaseServiceClient,
) {
    use composition_compat::portable::{
        CallContext, CallEffect, Callback, ServiceRef,
    };
    use std::{cell::Cell, rc::Rc};

    let calls = Rc::new(Cell::new(0));
    let observed = calls.clone();
    let context =
        CallContext::local(scope.context(), scope.context(), app.executor());
    let callback = Callback::publish(&context, move |_, value| {
        observed.set(observed.get() + 1);
        Box::pin(async move {
            let text = String::from_value(value)?;
            Ok(CallEffect::read(format!("host:{text}").into_value()?))
        })
    })
    .unwrap();
    let object = context
        .publish(Rc::new(lease::LeaseCounter::default()))
        .unwrap();
    let nested = lease::Nested {
        callback: callback.clone(),
        callbacks: vec![None, Some(callback)],
        object: ServiceRef::new(object).unwrap(),
    };

    // 真正进入内置/FFI 服务，模块调用产生两次回调和一次对象副作用。
    let returned = client.exchange(nested).await.unwrap();
    assert_eq!(calls.get(), 2);
    assert_eq!(returned.callbacks.len(), 2);
    assert!(returned.callbacks[0].is_none());
    for callback in
        [&returned.callback, returned.callbacks[1].as_ref().unwrap()]
    {
        let result: String = callback
            .call(&context, "after-return".to_owned())
            .await
            .unwrap();
        assert_eq!(result, "host:after-return");
    }
    let counter =
        lease::LeaseCounterClient::new(returned.object.object, context)
            .unwrap();
    assert_eq!(counter.bump().await.unwrap(), 2);
    assert_eq!(calls.get(), 4);
    eprintln!("host nested roundtrip: callbacks=2+2 counter=1+1");
}

#[test]
fn same_instance_roundtrip_releases_while_application_runs() {
    let mut fixture = fixture::Fixture::new();
    assert!(fixture.directory().exists());
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap();
    let dependencies = format!(
        "composition_dual_components={{path={:?}}}\n",
        root.join("dual-components"),
    );
    let (path, _) = fixture.build_with_dependencies(
        "lifetimes",
        include_str!("../../dual-components-module/src/lib.rs"),
        &dependencies,
    );
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(tokio::task::LocalSet::new().run_until(async {
            let app = Application::new();
            app.start().await.unwrap();
            drain().await;
            let baseline = app.executor().live_endpoints();
            let mut generations = std::collections::BTreeSet::new();
            for generation in 0..20 {
                // SAFETY: 仅加载本测试从正式薄入口本地编译的可信模块
                let library =
                    unsafe { NativeLibrary::open_versioned(&path) }.unwrap();
                let image = library
                    .image_path()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned();
                assert!(generations.insert(image.clone()), "每代映像路径唯一");
                #[cfg(target_os = "linux")]
                assert!(images().contains(&image), "本代映像必须实际加载");
                let source = library.clone();
                let service = app
                    .provide(
                        library.contract().clone(),
                        move |owner, executor| {
                            let source = source.clone();
                            Box::pin(
                                async move { source.object(&executor, owner) },
                            )
                        },
                    )
                    .await
                    .unwrap();
                let name = ComponentModule::interface_id().key();
                let preparation = app
                    .scope_root("prepare", vec![name.clone()])
                    .await
                    .unwrap();
                let prepared = app
                    .prepare_component_module(
                        preparation.require(&name).await.unwrap(),
                        preparation.context(),
                        inputs().into_value().unwrap(),
                    )
                    .await
                    .unwrap();
                preparation.close().await.unwrap();
                let installed = app.install_prepared(prepared).await.unwrap();
                let scope = app
                    .scope_root("consumer", vec![Echo::interface_id().key()])
                    .await
                    .unwrap();
                let echo = EchoClient::new(
                    scope.require(&Echo::interface_id().key()).await.unwrap(),
                    scope.context(),
                )
                .unwrap();
                let callback = echo.callback().await.unwrap();
                for text in ["first", "second"] {
                    assert_eq!(
                        echo.relay(callback.clone(), text.into())
                            .await
                            .unwrap(),
                        format!("returned:{text}")
                    );
                }
                drop(callback);
                scope.close().await.unwrap();
                drop(echo);
                installed.retire().await.unwrap();
                drop(installed);
                service.retire().await.unwrap();
                drain().await;
                assert_eq!(
                    library.live_instances(),
                    0,
                    "generation {generation}: Session cycle before shutdown"
                );
                assert_eq!(app.executor().live_endpoints(), baseline);
                assert!(library.try_close().is_ok());
                drain().await;
                assert!(
                    !images().contains(&image),
                    "generation {generation}: image retained {image}"
                );
                eprintln!(
                    "generation={generation} instances=0 endpoints={baseline} \
                     maps=0 image={image}"
                );
            }
            app.shutdown().await.unwrap();
        }));
}

async fn revoked_roundtrip(
    app: &Application,
    scope: &composition_host::Scope,
    client: &lease::LeaseServiceClient,
) {
    use composition_compat::{CapabilityGrant, Error};
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    let live = Arc::new(AtomicBool::new(true));
    let marker = live.clone();
    let grant = CapabilityGrant::checked(move || {
        if marker.load(Ordering::Acquire) {
            Ok(())
        } else {
            Err(Error::CapabilityRevoked)
        }
    })
    .unwrap();
    let caller = scope
        .context()
        .with_interfaces(app.interfaces().guarded(grant).unwrap());
    let guarded = lease::LeaseServiceClient::new(
        caller
            .require_object(&lease::LeaseService::interface_id().key())
            .await
            .unwrap(),
        caller,
    )
    .unwrap();
    let nested = guarded.nested().await.unwrap();
    let counter = lease::LeaseCounterClient::new(
        nested.object.object.clone(),
        scope.context(),
    )
    .unwrap();
    client.remember(nested).await.unwrap();
    // 同实例回传不能折叠掉原授权链，消费者和组件仍然保持开放。
    live.store(false, Ordering::Release);
    assert_eq!(
        client.recall("revoked".into()).await,
        Err(Error::CapabilityRevoked)
    );
    assert_eq!(counter.bump().await, Err(Error::CapabilityRevoked));
    assert!(
        app.provider(&lease::LeaseService::interface_id().key())
            .await
            .unwrap()
            .is_some()
    );
}

fn inputs() -> DeploymentInputs {
    DeploymentInputs {
        greeter: GreeterInputs {
            prefix: "echo:".into(),
        },
        echo: EchoInputs {
            greeter_name: "greeter".into(),
            suffix: "!".into(),
            fail_initialize: false,
            fail_cleanup: false,
            with_child: true,
        },
    }
}

async fn drain() {
    // 明确轮询执行器队列；这里不是以睡眠代替 Release 语义屏障
    for _ in 0..100 {
        tokio::task::yield_now().await;
    }
}

fn images() -> std::collections::BTreeSet<String> {
    #[cfg(target_os = "linux")]
    return std::fs::read_to_string("/proc/self/maps")
        .unwrap()
        .lines()
        .filter_map(|line| line.split_whitespace().last())
        .filter(|path| path.contains("composition-module-"))
        .map(str::to_owned)
        .collect();
    #[cfg(not(target_os = "linux"))]
    std::collections::BTreeSet::new()
}
