//! 真实core链路验证Schema公开、值限域、注册失败无发布及旧Reader拒绝。
use composition_compat::{Data, ExportObject, Object};
use composition_config::{Definition, ErrorKind};
use composition_host::{Application, Scope, configuration::*};
use serde_json::json;

fn definition(name: &str) -> Definition {
    Definition::new(
        name,
        json!({
            "description":"独立组件的配置", "type":"object",
            "properties": {"secret":{"description":"测试配置数据", "type":"string"}},
            "required":["secret"], "additionalProperties":false
        }),
    )
    .unwrap()
}
fn value(secret: &str) -> Data {
    Data::from_json(json!({"secret":secret})).unwrap()
}
async fn controller(
    app: &Application,
    name: &str,
) -> (Scope, Object, ConfigurationControlClient) {
    let scope = app.scope_root(name, vec![CONTROL.into()]).await.unwrap();
    let object = scope.require(CONTROL).await.unwrap();
    let client =
        ConfigurationControlClient::new(object.clone(), scope.context())
            .unwrap();
    (scope, object, client)
}

#[tokio::test]
async fn readers_are_scoped_and_metadata_never_contains_effective_values() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = Application::new();
            app.start().await.unwrap();
            install(&app).await.unwrap();
            let (publisher, object, control) =
                controller(&app, "publisher").await;
            control
                .register(definition("first"), value("SECRET_FIRST"))
                .await
                .unwrap()
                .unwrap();
            control
                .register(definition("second"), value("SECRET_SECOND"))
                .await
                .unwrap()
                .unwrap();

            let consumer = app
                .scope_root("consumer", vec![CATALOG.into()])
                .await
                .unwrap();
            assert!(
                consumer.require(CONTROL).await.is_err(),
                "普通目录依赖不能取得控制面"
            );
            let catalog = ConfigurationCatalogClient::new(
                consumer.require(CATALOG).await.unwrap(),
                consumer.context(),
            )
            .unwrap();
            let definitions = catalog.definitions().await.unwrap();
            assert_eq!(definitions.len(), 2);
            assert!(!format!("{definitions:?}").contains("SECRET_"));
            assert!(
                !ConfigurationReader::contract().methods.contains_key("bind")
            );

            // 可信装配方持有control对象，在消费者的真实上下文签发，只交付Reader。
            let factory =
                ConfigurationControlClient::new(object, consumer.context())
                    .unwrap();
            let binder = factory.binder("first".into()).await.unwrap().unwrap();
            let binder = ConfigurationBinderClient::new(
                binder.object,
                consumer.context(),
            )
            .unwrap();
            let bound = binder.activate().await.unwrap();
            let reader_object = bound.object.clone();
            let composition_compat::Value::Object(raw_reader) =
                reader_object.clone().into_value()
            else {
                panic!("本地Reader必须保留真实Object");
            };
            let issuer = app.provider(CATALOG).await.unwrap().unwrap();
            assert!(raw_reader.originates_from(&app.runtime(), issuer));
            let reader = ConfigurationReaderClient::new(
                bound.object,
                consumer.context(),
            )
            .unwrap();
            assert_eq!(
                reader.read().await.unwrap().value,
                value("SECRET_FIRST")
            );

            consumer.close().await.unwrap();
            let fresh = app.scope_root("fresh", vec![]).await.unwrap();
            let stale =
                ConfigurationReaderClient::new(reader_object, fresh.context())
                    .unwrap();
            assert!(
                stale.read().await.is_err(),
                "新调用者不能复活已关闭消费者的Reader"
            );
            fresh.close().await.unwrap();
            publisher.close().await.unwrap();
            app.shutdown().await.unwrap();
            assert_eq!(app.executor().live_endpoints(), 0);
        })
        .await;
}

#[tokio::test]
async fn invalid_registration_and_conflicts_leave_the_original_configuration_intact()
 {
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = Application::new();
            app.start().await.unwrap();
            install(&app).await.unwrap();
            let (scope, _, control) = controller(&app, "publisher").await;
            let invalid = Data::from_json(json!({"secret":42})).unwrap();
            assert_eq!(
                control
                    .register(definition("settings"), invalid)
                    .await
                    .unwrap()
                    .unwrap_err()
                    .kind,
                ErrorKind::InvalidValue
            );
            control
                .register(definition("settings"), value("original"))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(
                control
                    .register(definition("settings"), value("replacement"))
                    .await
                    .unwrap()
                    .unwrap_err()
                    .kind,
                ErrorKind::Conflict
            );
            let binder =
                control.binder("settings".into()).await.unwrap().unwrap();
            let binder =
                ConfigurationBinderClient::new(binder.object, scope.context())
                    .unwrap();
            let bound = binder.activate().await.unwrap();
            let object = bound.object.clone();
            let reader =
                ConfigurationReaderClient::new(bound.object, scope.context())
                    .unwrap();
            assert_eq!(reader.read().await.unwrap().value, value("original"));
            scope.close().await.unwrap();
            let (replacement, _, new_control) =
                controller(&app, "new-publisher").await;
            new_control
                .register(definition("settings"), value("new-instance"))
                .await
                .unwrap()
                .unwrap();
            let fresh = app.scope_root("stale-check", vec![]).await.unwrap();
            let stale = ConfigurationReaderClient::new(object, fresh.context())
                .unwrap();
            assert!(
                stale.read().await.is_err(),
                "新调用者不能借同名对象复活旧Reader"
            );
            fresh.close().await.unwrap();
            replacement.close().await.unwrap();
            app.shutdown().await.unwrap();
            assert_eq!(app.executor().live_endpoints(), 0);
        })
        .await;
}
