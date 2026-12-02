//! 配置字段在真实业务代次解析；不同实例不共享段或Reader代次。
use composition_compat::{
    ExportObject, GuestContext, InterfaceId, LocalExecutor, Result,
    component_interface,
};
use composition_config::{ConfigBinding, ConfigRef, Definition, JsonSchema};
use composition_host::{
    Application, Component,
    configuration::{self, CONTROL, ConfigurationControlClient},
};
use serde::Deserialize;
use serde_json::json;
use std::{cell::RefCell, rc::Rc};

/// 某个实例的请求设置。
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(crate = "composition_config::schemars")]
struct Settings {
    /// 实例的问候文字。
    text: String,
    /// 省略时使用serde默认，null保持为None。
    #[serde(default = "default_limit")]
    limit: Option<u32>,
}
fn default_limit() -> Option<u32> {
    Some(7)
}

/// 独立类型的开关。
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(crate = "composition_config::schemars")]
struct Toggle {
    /// 是否启用。
    enabled: bool,
}

#[derive(Component)]
struct Ping {
    #[input]
    text: String,
}
#[component_interface(namespace = "config_test", name = "ping", version = 1)]
impl Ping {
    /// 返回依赖的代次标签。
    pub fn text(&self) -> Result<String> {
        Ok(self.text.clone())
    }
}

#[derive(Component)]
#[component(identity = inputs.identity.clone(), initialize = record)]
struct Configured {
    #[config]
    settings: ConfigRef<Settings>,
    #[inject]
    ping: PingClient,
    #[input]
    identity: InterfaceId,
    #[input]
    saved: Rc<RefCell<Vec<ConfigRef<Settings>>>>,
}
async fn record(
    instance: Configured,
    _owner: GuestContext,
    _executor: LocalExecutor,
) -> Result<Configured> {
    instance.saved.borrow_mut().push(instance.settings.clone());
    Ok(instance)
}
#[component_interface(
    namespace = "config_test",
    name = "configured",
    version = 1
)]
impl Configured {
    /// 返回本实例配置与当前依赖，不重新选择配置段。
    pub async fn text(&self) -> Result<String> {
        let snapshot = self.settings.read().await?;
        let ping = self.ping.text().await?;
        Ok(format!(
            "{}:{:?}:{ping}:{}",
            snapshot.value.text, snapshot.value.limit, self.identity.name
        ))
    }
}
#[derive(Component)]
struct Toggled {
    #[config]
    settings: ConfigRef<Toggle>,
}
#[component_interface(namespace = "config_test", name = "toggled", version = 1)]
impl Toggled {
    /// 读取另一个配置类型。
    pub async fn enabled(&self) -> Result<bool> {
        Ok(self.settings.read().await?.value.enabled)
    }
}
fn identity(name: &str) -> InterfaceId {
    InterfaceId {
        namespace: "config_test".into(),
        name: name.into(),
        major: 1,
    }
}
async fn configured_client(
    app: &Application,
    name: &str,
) -> (composition_host::Scope, ConfiguredClient) {
    let id = identity(name);
    let scope = app.scope_root(name, vec![id.key()]).await.unwrap();
    let object = scope.require(&id.key()).await.unwrap();
    let client = ConfiguredClient::new_at(object, scope.context(), id).unwrap();
    (scope, client)
}
#[tokio::test]
async fn real_activation_keeps_independent_bindings_after_install_scope_closes()
{
    tokio::task::LocalSet::new()
        .run_until(verify_bindings())
        .await;
}
async fn verify_bindings() {
    let app = Application::new();
    app.start().await.unwrap();
    configuration::install(&app).await.unwrap();
    let publisher = app
        .scope_root("publisher", vec![CONTROL.into()])
        .await
        .unwrap();
    let control_object = publisher.require(CONTROL).await.unwrap();
    let control = ConfigurationControlClient::new(
        control_object.clone(),
        publisher.context(),
    )
    .unwrap();
    for (id, value) in [
        ("first", json!({"text":"first"})),
        ("second", json!({"text":"second", "limit":null})),
    ] {
        control
            .register(
                Definition::typed::<Settings>(id).unwrap(),
                composition_compat::Data::from_json(value).unwrap(),
            )
            .await
            .unwrap()
            .unwrap();
    }
    control
        .register(
            Definition::typed::<Toggle>("toggle").unwrap(),
            composition_compat::Data::from_json(json!({"enabled":true}))
                .unwrap(),
        )
        .await
        .unwrap()
        .unwrap();

    // 只在安装Scope签发Binder，不在这里获取Reader。
    let temporary = app.scope_root("temporary-install", vec![]).await.unwrap();
    let installer =
        ConfigurationControlClient::new(control_object, temporary.context())
            .unwrap();
    let first = installer.binder("first".into()).await.unwrap().unwrap();
    let second = installer.binder("second".into()).await.unwrap().unwrap();
    let toggle = installer.binder("toggle".into()).await.unwrap().unwrap();
    temporary.close().await.unwrap();

    let ping = app
        .install::<Ping>(PingInputs { text: "A".into() })
        .await
        .unwrap();
    // 不同Schema类型不能仅因同属配置协议而互相绑定。
    assert!(
        app.install::<Toggled>(ToggledInputs {
            settings: ConfigBinding::new(first.object.clone()).unwrap(),
        })
        .await
        .is_err()
    );
    let saved = Rc::new(RefCell::new(Vec::new()));
    let first = app
        .install::<Configured>(ConfiguredInputs {
            settings: ConfigBinding::new(first.object).unwrap(),
            identity: identity("first"),
            saved: saved.clone(),
        })
        .await
        .unwrap();
    let second = app
        .install::<Configured>(ConfiguredInputs {
            settings: ConfigBinding::new(second.object).unwrap(),
            identity: identity("second"),
            saved: saved.clone(),
        })
        .await
        .unwrap();
    let toggled = app
        .install::<Toggled>(ToggledInputs {
            settings: ConfigBinding::new(toggle.object).unwrap(),
        })
        .await
        .unwrap();
    let (one_scope, one) = configured_client(&app, "first").await;
    let (two_scope, two) = configured_client(&app, "second").await;
    assert_eq!(one.text().await.unwrap(), "first:Some(7):A:first");
    assert_eq!(two.text().await.unwrap(), "second:None:A:second");
    let toggle_scope = app
        .scope_root("toggle-reader", vec![Toggled::interface_id().key()])
        .await
        .unwrap();
    let toggle = ToggledClient::new(
        toggle_scope
            .require(&Toggled::interface_id().key())
            .await
            .unwrap(),
        toggle_scope.context(),
    )
    .unwrap();
    assert!(toggle.enabled().await.unwrap());
    let old = saved.borrow()[0].clone();
    let snapshot = old.read().await.unwrap();
    assert_eq!(snapshot.definition, "first");
    assert!(snapshot.revision > 0);
    one_scope.close().await.unwrap();
    two_scope.close().await.unwrap();
    toggle_scope.close().await.unwrap();

    ping.retire().await.unwrap();
    app.install::<Ping>(PingInputs { text: "B".into() })
        .await
        .unwrap();
    app.runtime().settle().await.unwrap();
    assert!(old.read().await.is_err());
    let (scope, one) = configured_client(&app, "first").await;
    assert_eq!(one.text().await.unwrap(), "first:Some(7):B:first");
    assert_eq!(saved.borrow().len(), 4);
    scope.close().await.unwrap();
    first.retire().await.unwrap();
    second.retire().await.unwrap();
    toggled.retire().await.unwrap();
    publisher.close().await.unwrap();
    app.shutdown().await.unwrap();
    assert_eq!(app.executor().live_endpoints(), 0);
}
