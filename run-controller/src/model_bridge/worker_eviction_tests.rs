//! 真实HTTP在途时逐出缓存，原代理、审计回执及所属域仍完整存活。
use super::*;
use crate::model_bridge::factory_cache::FactoryCache;

pub(super) async fn scenario(observed: Threads) {
    let root = tempfile::tempdir().unwrap();
    let app = Application::new();
    app.start().await.unwrap();
    app.configure_execution(composition_host::ExecutionSettings {
        workers: 2,
        ..Default::default()
    })
    .await
    .unwrap();
    observed.select(&app);
    magumu_model::network_audit::install(
        &app,
        magumu_model::network_audit::Settings {
            mode: magumu_model::network_audit::Mode::Required,
            ..Default::default()
        },
        Some(root.path().join("audit")),
    )
    .await
    .unwrap();
    let owner = app
        .scope(
            "cache.owner",
            vec![magumu_model::network_audit::INTERFACE.into()],
        )
        .await
        .unwrap();
    let caller = app
        .scope(
            "cache.caller",
            vec![magumu_model::network_audit::INTERFACE.into()],
        )
        .await
        .unwrap();
    let adapter = AdapterFactory {
        application: app.clone(),
        attachments: AttachmentStore::new(root.path().join("attachments")),
        responses: false,
        pools: Rc::new(RefCell::new(FactoryCache::new(1, 4096))),
        executor: app.executor(),
        owner: owner.context(),
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let backend = Rc::new(
        adapter
            .open_model(caller.context(), request("old", &endpoint, false))
            .await
            .unwrap()
            .unwrap(),
    );
    backend
        .tokens(caller.context(), TokenInput::Text("warm".into()))
        .await
        .unwrap();
    let entered = Rc::new(tokio::sync::Notify::new());
    let release = Rc::new(tokio::sync::Notify::new());
    let server = tokio::task::spawn_local({
        let (entered, release) = (entered.clone(), release.clone());
        async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            receive(&mut socket).await;
            entered.notify_one();
            release.notified().await;
            let body = concat!(
                "data: {\"choices\":[{\"delta\":{\"content\":\"worker reply\"},\"finish_reason\":null}]}\n\n",
                "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
                "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":123,\"completion_tokens\":7}}\n\n",
                "data: [DONE]\n\n",
            );
            socket.write_all(format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()
            ).as_bytes()).await.unwrap();
        }
    });
    let operation = tokio::task::spawn_local({
        let (backend, app, caller) =
            (backend.clone(), app.clone(), caller.clone());
        async move { generate(&backend, &app, &caller).await }
    });
    entered.notified().await;
    let replacement = adapter
        .open_model(caller.context(), request("new", &endpoint, false))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(adapter.pools.borrow().len(), 1);
    assert!(!operation.is_finished());
    replacement
        .tokens(caller.context(), TokenInput::Text("new".into()))
        .await
        .unwrap();
    release.notify_one();
    operation.await.unwrap();
    server.await.unwrap();
    let page = magumu_model::network_audit::Client::new(app.clone())
        .page(0, 10)
        .await
        .unwrap();
    assert_eq!(page.records.len(), 1);
    drop((backend, replacement, adapter));
    caller.close().await.unwrap();
    assert!(
        app.status()
            .await
            .unwrap()
            .fibers
            .iter()
            .all(|fiber| fiber.name != "network.request"),
        "审计undo须在原core路径排空"
    );
    owner.close().await.unwrap();
    app.shutdown().await.unwrap();
    assert_eq!(app.executor().live_endpoints(), 0);
}
