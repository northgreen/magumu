//! 外部Rust调用者通过生成客户端使用公开能力，不需要手写方法名、Value解构或内部Authority
use composition_host::Application;
use magumu_run_controller::{
    DemoModel, Journal, Model, Tools, start_in_application,
};
use magumu_session_api::Snapshot;
use magumu_tui::{
    Bindings,
    components::{
        BufferClient, DesktopClient, DesktopSession, SurfaceClient,
        WindowClient, desktop_contract,
    },
};
use std::{collections::BTreeMap, rc::Rc};

#[tokio::test]
async fn public_typed_clients_preserve_the_content_owner_and_reject_retired_capabilities()
 {
    tokio::task::LocalSet::new()
        .run_until(typed_desktop_roundtrip())
        .await;
}

async fn typed_desktop_roundtrip() {
    let application = Application::new();
    application.start().await.unwrap();
    let models =
        BTreeMap::from([("demo".into(), Rc::new(DemoModel) as Rc<dyn Model>)]);
    let magumu_run_controller::StartedSession {
        client,
        runtime: _runtime,
    } = start_in_application(
        application.clone(),
        magumu_run_controller::AgentSettings::demo(),
        models,
        Tools::in_application(application.clone()),
        Journal::memory(),
        Snapshot::default(),
    )
    .unwrap();
    let session = DesktopSession::mount(&client, Bindings::default())
        .await
        .unwrap();

    // 这个外部调用者只声明公开Desktop，没有取得Control或终端绘制能力
    let interface = desktop_contract().interface.key();
    let caller = application
        .scope_root("typed-ui-extension", vec![interface.clone()])
        .await
        .unwrap();
    let context = caller.context();
    let desktop = DesktopClient::new(
        caller.require(&interface).await.unwrap(),
        context.clone(),
    )
    .unwrap();
    let handle = desktop
        .attach("typed.example".into(), "类型化面板".into())
        .await
        .unwrap();
    let buffer = BufferClient::new(handle.object, context.clone()).unwrap();
    let revision = buffer.revision().await.unwrap();
    let updated = buffer
        .update(revision, "直接调用语义方法，保留中文与emoji 🦀".into())
        .await
        .unwrap();
    assert!(updated > revision);
    assert!(buffer.text().await.unwrap().contains("中文与emoji 🦀"));

    // 子能力仍绑定原内容owner，窗口分割返回同一种受检对象
    let handle = buffer.window(false).await.unwrap();
    let window = WindowClient::new(handle.object, context.clone()).unwrap();
    window.focus().await.unwrap();
    let split = magumu_tui::components::WindowSplit {
        axis: magumu_tui::framework::Axis::Horizontal,
        size: magumu_tui::framework::SplitSize::Percent(50),
    };
    let handle = window.split(split).await.unwrap();
    let second = WindowClient::new(handle.object, context.clone()).unwrap();
    assert_eq!(second.viewport().await.unwrap().cursor, 0);
    second.close().await.unwrap();

    let handle = buffer.surface().await.unwrap();
    let surface = SurfaceClient::new(handle.object, context).unwrap();
    let revision = surface.revision().await.unwrap();
    let batch = magumu_tui::scene::Batch {
        revision,
        edits: vec![magumu_tui::scene::Edit::Clear],
    };
    assert_eq!(surface.commit(batch).await.unwrap(), revision + 1);
    assert_eq!(surface.revision().await.unwrap(), revision + 1);
    assert!(client.snapshot().await.unwrap().runs.is_empty());

    // Desktop代码仍活着，但内容提供者退役后这些旧客户端不能继续操作
    caller.close().await.unwrap();
    assert!(buffer.text().await.is_err());
    assert!(window.viewport().await.is_err());
    assert!(surface.revision().await.is_err());
    session.close().await.unwrap();
    client.shutdown().await.unwrap();
    application.shutdown().await.unwrap();
    assert_eq!(application.executor().live_endpoints(), 0);
}
