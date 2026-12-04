//! core已受理的真实工作域Factory创建在所有观察者取消后仍完成一次。
use super::*;
use composition_compat::portable::{CallContext, ServiceRef};
use composition_compat::{ComponentValue, Effect};
use magumu_model::{Factory, FactoryClient};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

#[tokio::test]
async fn accepted_worker_factory_finishes_after_all_observers_cancel() {
    tokio::task::LocalSet::new()
        .run_until(async {
            tokio::time::timeout(Duration::from_secs(10), scenario())
                .await
                .unwrap();
        })
        .await;
}
async fn scenario() {
    let app = Application::new();
    app.start().await.unwrap();
    app.configure_execution(composition_host::ExecutionSettings {
        workers: 1,
        ..Default::default()
    })
    .await
    .unwrap();
    let owner = app.scope("creation.worker.owner", vec![]).await.unwrap();
    let domain = app.workers().unwrap().remove(0);
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let builds = Arc::new(AtomicUsize::new(0));
    let entries: Creations<ServiceRef<Factory>> =
        Rc::new(RefCell::new(BTreeMap::new()));
    let source = Box::pin({
        let (entered, release, builds, parent) = (
            entered.clone(),
            release.clone(),
            builds.clone(),
            owner.context(),
        );
        async move {
            let value = parent.clone().execute(domain.dispatcher(), move |executor| Box::pin(async move {
                entered.notify_one(); release.notified().await;
                builds.fetch_add(1, Ordering::SeqCst);
                let provider = serde_json::from_value(serde_json::json!({
                    "name":"cancelled-observers", "adapter":"openai-chat-completions",
                    "endpoint":"http://127.0.0.1:9", "models":[{"model":"remote","context_length":8192}]
                })).unwrap();
                let factory = Factory::new(vec![provider], None).map_err(|error| composition_compat::Error::InvalidOperation(error.to_string()))?;
                let context = CallContext::local(parent.clone(), parent, executor);
                Ok(Effect::read(context.publish(Rc::new(factory))?.into_value()))
            })).await.map_err(|error| Error::Protocol(error.to_string()))?;
            ServiceRef::<Factory>::from_value(value)
                .map_err(|error| Error::Protocol(error.to_string()))
        }
    });
    let creation =
        Creation::start(owner.context(), entries.clone(), None, source);
    entries.borrow_mut().insert(None, creation.clone());
    let first = tokio::task::spawn_local({
        let creation = creation.clone();
        async move { creation.wait().await }
    });
    let second = tokio::task::spawn_local({
        let creation = creation.clone();
        async move { creation.wait().await }
    });
    entered.notified().await;
    first.abort();
    second.abort();
    let _ = first.await;
    let _ = second.await;
    assert!(creation.pending());
    release.notify_one();
    while creation.pending() {
        tokio::task::yield_now().await;
    }
    assert_eq!(builds.load(Ordering::SeqCst), 1);
    let factory = creation.wait().await.unwrap();
    let count = FactoryClient::new(
        factory.object.clone(),
        CallContext::caller(owner.context()),
    )
    .unwrap()
    .count(
        "cancelled-observers/remote".into(),
        magumu_model::service::CountingInput::Text("still alive".into()),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(count > 0);
    drop(factory);
    drop(creation);
    entries.borrow_mut().clear();
    owner.close().await.unwrap();
    app.shutdown().await.unwrap();
    assert_eq!(app.executor().live_endpoints(), 0);
}
