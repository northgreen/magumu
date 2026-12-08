//! 固定宿主后晚编译独立 Tokio 动态库，八轮真实 I/O、回调和物理卸载。
use composition_compat::{CapabilityGrant, Effect, Error, Value};
use composition_host::Application;
use composition_native::NativeLibrary;
use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
#[path = "dynamic/fixture.rs"]
mod fixture;

#[test]
fn independent_tokio_module_io_and_eight_physical_unloads() {
    let mut fixture = fixture::Fixture::new();
    assert!(fixture.directory().exists());
    let (path, _) = fixture.build_with_dependencies(
        "async_io",
        include_str!("fixtures/async_io.rs"),
        concat!(
            "tokio={version=\"1\",features=[\"rt\",\"net\",\"process\",",
            "\"time\",\"io-util\"]}",
        ),
    );
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(tokio::task::LocalSet::new().run_until(async {
            for _ in 0..8 {
                exercise(&path).await;
            }
        }));
}

async fn exercise(path: &Path) {
    // SAFETY: fixture 刚刚编译的可信库；模块 Tokio 静态链接在独立映像。
    let library =
        unsafe { NativeLibrary::open_isolated(path, None).await }.unwrap();
    let image = library.image_path().unwrap().to_owned();
    let app = Application::new();
    app.start().await.unwrap();
    let native = library.clone();
    let service = app
        .provide(library.contract().clone(), move |owner, executor| {
            let native = native.clone();
            Box::pin(async move { native.object_async(&executor, owner).await })
        })
        .await
        .unwrap();
    let scope = app
        .scope_root("async-io", vec![library.contract().interface.key()])
        .await
        .unwrap();
    let caller = scope.context();
    let object = scope
        .require(&library.contract().interface.key())
        .await
        .unwrap();
    {
        let process = object.invoke(&caller, "process", vec![]);
        tokio::pin!(process);
        tokio::select! {
            result = &mut process => panic!("模块提前完成: {result:?}"),
            _ = tokio::time::sleep(Duration::from_millis(2)) => {},
        }
        let output = tokio::time::timeout(Duration::from_secs(5), process)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(output.string().unwrap(), "module-reactor");
    }

    let callback = app
        .executor()
        .endpoint(|_, value| {
            Box::pin(async move {
                let text = value.string()?;
                Ok(Effect::read(Value::String(format!("host:{text}"))))
            })
        })
        .unwrap();
    let value = object
        .invoke(&caller, "callback", vec![Value::Handle(callback)])
        .await
        .unwrap();
    assert_eq!(value.string().unwrap(), "host:module-reactor");

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let peer = tokio::task::spawn_local(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut request = [0; 7];
        socket.read_exact(&mut request).await.unwrap();
        assert_eq!(&request, b"request");
        socket.write_all(b"response").await.unwrap();
    });
    let response = object
        .invoke(&caller, "network", vec![Value::String(address)])
        .await
        .unwrap();
    assert_eq!(response.string().unwrap(), "response");
    peer.await.unwrap();

    let cleaned = Arc::new(AtomicUsize::new(0));
    let observed = cleaned.clone();
    let cleanup = app
        .executor()
        .endpoint(move |_, value| {
            let observed = observed.clone();
            Box::pin(async move {
                assert_eq!(value.string()?, "cleanup");
                observed.fetch_add(1, Ordering::AcqRel);
                Ok(Effect::read(Value::Null))
            })
        })
        .unwrap();
    assert!(matches!(object.invoke(&caller, "error_effect", vec![
        Value::Handle(cleanup),
    ]).await, Err(Error::NativeRemote(message))
        if message == "explicit-module-error"));
    assert_eq!(cleaned.load(Ordering::Acquire), 0);

    let allowed = Arc::new(AtomicBool::new(true));
    let checked = allowed.clone();
    let grant = CapabilityGrant::checked(move || {
        if checked.load(Ordering::Acquire) {
            Ok(())
        } else {
            Err(Error::CapabilityRevoked)
        }
    })
    .unwrap();
    let guarded =
        caller.with_interfaces(app.interfaces().guarded(grant).unwrap());
    let cancelled = tokio::time::timeout(
        Duration::from_millis(2),
        object.invoke(&guarded, "process", vec![]),
    )
    .await;
    assert!(cancelled.is_err());
    allowed.store(false, Ordering::Release);
    assert!(matches!(
        object.invoke(&guarded, "process", vec![]).await,
        Err(Error::CapabilityRevoked)
    ));
    drop(guarded);

    drop(object);
    drop(caller);
    scope.close().await.unwrap();
    assert_eq!(
        cleaned.load(Ordering::Acquire),
        1,
        "业务错误回执与取消后的真实工作必须由父作用域排空"
    );
    service.retire().await.unwrap();
    library.drain().await.unwrap();
    assert_eq!(library.live_instances(), 0);
    assert!(library.try_close().is_ok());
    tokio::time::timeout(Duration::from_secs(5), async {
        while image.exists() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    #[cfg(target_os = "linux")]
    {
        let mappings = std::fs::read_to_string("/proc/self/maps").unwrap();
        assert!(
            !mappings.contains(image.to_str().unwrap()),
            "线程 TLS 退出后应完成物理 dlclose"
        );
    }
    app.shutdown().await.unwrap();
    assert_eq!(app.executor().live_endpoints(), 0);
}
