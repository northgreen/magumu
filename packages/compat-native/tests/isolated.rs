//! 同步模块执行时真实宿主timer、实时撤权、回调重入和代码回收。
use composition_compat::{CapabilityGrant, Effect, Error, Value};
use composition_host::Application;
use composition_native::NativeLibrary;
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

#[path = "dynamic/fixture.rs"]
mod fixture;

#[test]
fn isolated_steps_keep_host_responsive_and_drain_before_unload() {
    let mut fixture = fixture::Fixture::new();
    assert!(fixture.directory().exists());
    let (path, _) =
        fixture.build("isolated", include_str!("fixtures/isolated.rs"));
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(tokio::task::LocalSet::new().run_until(async move {
            // SAFETY: 此处只加载本测试编译的可信模块。
            let library = unsafe { NativeLibrary::open_isolated(path, None).await }.unwrap();
            let image = library.image_path().unwrap().to_owned();
            let app = Application::new();
            app.start().await.unwrap();
            let native = library.clone();
            let service = app
                .provide(library.contract().clone(), move |owner, executor| {
                    let library = native.clone();
                    Box::pin(async move { library.object_async(&executor, owner).await })
                })
                .await
                .unwrap();
            let scope = app
                .scope_root(
                    "isolated.consumer",
                    vec![library.contract().interface.key()],
                )
                .await
                .unwrap();
            let live = Arc::new(AtomicBool::new(true));
            let checked = live.clone();
            let grant = CapabilityGrant::checked(move || {
                checked
                    .load(Ordering::Acquire)
                    .then_some(())
                    .ok_or(Error::CapabilityRevoked)
            })
            .unwrap();
            let caller = scope
                .context()
                .with_interfaces(app.interfaces().guarded(grant).unwrap());
            let object = caller
                .require_object(&library.contract().interface.key())
                .await
                .unwrap();
            assert!(matches!(
                object.invoke(&caller, "same_thread", vec![]).await.unwrap(),
                Value::Bool(true)
            ));
            {
                let call = object.invoke(&caller, "block", vec![Value::Unsigned(400)]);
                tokio::pin!(call);
                let started = Instant::now();
                tokio::select! {
                    result = &mut call => panic!("同步步骤抢在timer前完成: {result:?}"),
                    _ = tokio::time::sleep(Duration::from_millis(50)) => {}
                }
                assert!(started.elapsed() < Duration::from_millis(250));
                assert_eq!(library.live_instances(), 1, "在途同步调用必须保留代码");
                live.store(false, Ordering::Release);
                assert!(matches!(
                    object.invoke(&caller, "same_thread", vec![]).await,
                    Err(Error::CapabilityRevoked)
                ));
                assert!(matches!(call.await.unwrap(), Value::Bool(true)));
                assert!(started.elapsed() >= Duration::from_millis(350));
            }
            drop(object);
            drop(caller);
            let caller = scope.context();
            let object = caller
                .require_object(&library.contract().interface.key())
                .await
                .unwrap();
            let nested = object.clone();
            let callback = app
                .executor()
                .endpoint(move |context, _| {
                    let object = nested.clone();
                    Box::pin(async move {
                        let value = object.invoke(&context, "same_thread", vec![]).await?;
                        Ok(Effect::read(value))
                    })
                })
                .unwrap();
            let returned = tokio::time::timeout(
                Duration::from_secs(2),
                object.invoke(&caller, "callback", vec![Value::Handle(callback)]),
            )
            .await
            .unwrap()
            .unwrap();
            assert!(
                matches!(returned, Value::Bool(true)),
                "同实例宿主回调必须可重入"
            );

            let cancelled = tokio::time::timeout(
                Duration::from_millis(50),
                object.invoke(&caller, "block", vec![Value::Unsigned(400)]),
            )
            .await;
            assert!(cancelled.is_err(), "宿主timer须在同步步骤返回前执行");
            assert_eq!(library.live_instances(), 1, "取消观察仍保留在途实例");
            drop(object);
            drop(caller);
            scope.close().await.unwrap();
            service.retire().await.unwrap();
            library.drain().await.unwrap();
            assert_eq!(library.live_instances(), 0);
            assert!(library.try_close().is_ok());
            for _ in 0..100 {
                if !image.exists() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            assert!(!image.exists(), "排空后专属线程须释放冻结映像");
            app.shutdown().await.unwrap();
            assert_eq!(app.executor().live_endpoints(), 0);
        }));
}
