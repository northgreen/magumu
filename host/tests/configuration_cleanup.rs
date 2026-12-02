//! 退役清理可以读取自己的冻结配置，但不能让新调用者复活旧授权。
use composition_compat::{Data, Effect, Value};
use composition_config::{
    Definition,
    protocol::{ConfigurationBinderClient, ConfigurationReaderClient},
};
use composition_host::{
    Application,
    configuration::{self, CONTROL, ConfigurationControlClient},
};
use serde_json::json;
use std::{cell::Cell, rc::Rc};

#[tokio::test]
async fn real_cleanup_can_read_the_consumers_frozen_configuration() {
    exercise(false).await;
}

#[tokio::test]
async fn application_shutdown_keeps_frozen_configuration_available_to_cleanup()
{
    exercise(true).await;
}

async fn exercise(root_shutdown: bool) {
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = Application::new();
            app.start().await.unwrap();
            configuration::install(&app).await.unwrap();
            let publisher = app
                .scope_root("config.publisher", vec![CONTROL.into()])
                .await
                .unwrap();
            let control = ConfigurationControlClient::new(
                publisher.require(CONTROL).await.unwrap(),
                publisher.context(),
            )
            .unwrap();
            let definition = Definition::new(
                "cleanup.settings",
                json!({
                    "description":"清理所需的设置", "type":"object",
                    "properties":{"enabled":{"description":"清理标记", "type":"boolean"}},
                    "required":["enabled"], "additionalProperties":false
                }),
            )
            .unwrap();
            let expected = Data::from_json(json!({"enabled":true})).unwrap();
            control
                .register(definition, expected.clone())
                .await
                .unwrap()
                .unwrap();
            let binder = control
                .binder("cleanup.settings".into())
                .await
                .unwrap()
                .unwrap();
            let consumer = app.scope_root("config.consumer", vec![]).await.unwrap();
            let binder = ConfigurationBinderClient::new(binder.object, consumer.context()).unwrap();
            let object = binder.activate().await.unwrap().object;
            let stale_object = object.clone();
            let observed = Rc::new(Cell::new(false));
            let recorded = observed.clone();
            let cleanup = app
                .executor()
                .endpoint(move |_, _| {
                    let object = object.clone();
                    let expected = expected.clone();
                    let recorded = recorded.clone();
                    Box::pin(async move {
                        Ok(Effect::new(
                            Value::Null,
                            Box::new(move |context| {
                                Box::pin(async move {
                                    let reader = ConfigurationReaderClient::new(object, context)?;
                                    assert_eq!(reader.read().await?.value, expected);
                                    recorded.set(true);
                                    Ok(())
                                })
                            }),
                        ))
                    })
                })
                .unwrap();
            consumer
                .context()
                .invoke(cleanup, Value::Null)
                .await
                .unwrap();
            if root_shutdown {
                app.shutdown().await.unwrap();
                assert!(observed.get());
                assert_eq!(app.executor().live_endpoints(), 0);
                return;
            }
            consumer
                .close()
                .await
                .expect("清理中的配置读取不能使组件Faulted");
            assert!(observed.get());
            let fresh = app.scope_root("config.new-caller", vec![]).await.unwrap();
            let stale = ConfigurationReaderClient::new(stale_object, fresh.context()).unwrap();
            assert!(stale.read().await.is_err());
            fresh.close().await.unwrap();
            publisher.close().await.unwrap();
            app.shutdown().await.unwrap();
            assert_eq!(app.executor().live_endpoints(), 0);
        })
        .await;
}
