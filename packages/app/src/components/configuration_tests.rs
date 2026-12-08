//! 真正经过 Manager、Lua 工厂和受管 Reader 的组件专属设置。
use super::*;
use magumu::configuration::discovery::publication_path;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const SOURCE: &str = r#"
return function(ctx)
    local binder = ctx:capability('configuration')
    local reader = binder:activate()
    local contract = ctx:describe('fullassembly.configured/v1')
    return ctx:object(contract, {
        get = function()
            return reader:read().value.greeting
        end,
    })
end
"#;
fn publish(root: &Path, schema: Value) {
    std::fs::write(
        publication_path(&root.join("configured.lua")),
        json!({
            "version": 1,
            "backend": "lua",
            "interface": "fullassembly.configured/v1",
            "source_sha256": format!("{:x}", Sha256::digest(
                std::fs::read(root.join("configured.lua")).unwrap()
            )),
            "schema": schema
        })
        .to_string(),
    )
    .unwrap();
}
fn schema() -> Value {
    json!({
        "description": "组件自己的设置，随组件替换生效。",
        "type": "object",
        "additionalProperties": false,
        "properties": {
            "greeting": {
                "description": "实际服务返回的字符串。",
                "type": "string"
            }
        },
        "required": ["greeting"]
    })
}
fn manifest(root: &Path, greeting: Value) -> PathBuf {
    let path = root.join("configured.json");
    std::fs::write(
        &path,
        json!({
            "name": "configured",
            "backend": "lua",
            "backend_version": 2,
            "path": "configured.lua",
            "target": {
                "kind": "service",
                "interface": "fullassembly.configured/v1",
                "contract": assembly_tests::contract("configured")
            },
            "settings": {"greeting": greeting}
        })
        .to_string(),
    )
    .unwrap();
    path
}
#[tokio::test]
async fn unknown_component_reads_scoped_settings_and_keeps_old_on_failure() {
    tokio::task::LocalSet::new().run_until(exercise()).await;
}
async fn exercise() {
    // 准备：只有语言 Backend 和管理器，不创建模型、Run 或 Task。
    let application = Application::new();
    test_language::install(&application).await;
    let manager = Manager::install(application.clone(), Tools::default())
        .await
        .unwrap();
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    std::fs::write(root.join("configured.lua"), SOURCE).unwrap();
    publish(root, schema());
    let path = manifest(root, json!("original"));
    // 触发：实际工厂获得限域 Binder；服务方法从 Reader 读取。
    manager.load_file(&path).await.unwrap();
    let caller = application
        .scope_root(
            "test.configuration",
            vec!["fullassembly.configured/v1".into()],
        )
        .await
        .unwrap();
    assert!(
        caller
            .require(composition_host::configuration::CONTROL)
            .await
            .is_err()
    );
    let object = caller.require("fullassembly.configured/v1").await.unwrap();
    let old = application
        .provider("fullassembly.configured/v1")
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(object.invoke(&caller.context(), "get", vec![])
        .await.unwrap(), Wire::String(value) if value == "original"));

    // 断言：错设置、缺说明和坏 Schema 都不能替换旧实例。
    reject_invalid_candidates(&manager, root).await;
    reject_failed_activation(&application, &manager, root).await;
    assert_eq!(
        application
            .provider("fullassembly.configured/v1")
            .await
            .unwrap()
            .unwrap(),
        old
    );
    assert!(matches!(object.invoke(&caller.context(), "get", vec![])
        .await.unwrap(), Wire::String(value) if value == "original"));

    publish(root, schema());
    manager.reload("configured").await.unwrap();
    let new_caller = application
        .scope_root(
            "test.configuration.new",
            vec!["fullassembly.configured/v1".into()],
        )
        .await
        .unwrap();
    let fresh = new_caller
        .require("fullassembly.configured/v1")
        .await
        .unwrap();
    assert!(matches!(fresh.invoke(&new_caller.context(), "get", vec![])
        .await.unwrap(), Wire::String(value) if value == "replacement"));
    new_caller.close().await.unwrap();
    assert!(
        object
            .invoke(&caller.context(), "get", vec![])
            .await
            .is_err()
    );
    // 回收：候选、服务和配置代次不得遗留 endpoint。
    caller.close().await.unwrap();
    manager.unload("configured").await.unwrap();
    application.shutdown().await.unwrap();
    assert_eq!(application.executor().live_endpoints(), 0);
}

async fn reject_invalid_candidates(manager: &Manager, root: &Path) {
    manifest(root, json!(42));
    assert!(manager.reload("configured").await.is_err());
    manifest(root, json!("replacement"));
    let mut broken = schema();
    broken["properties"]["greeting"]
        .as_object_mut()
        .unwrap()
        .remove("description");
    publish(root, broken);
    assert!(manager.reload("configured").await.is_err());
    let mut broken = schema();
    broken["properties"]["greeting"]["type"] = json!("invalid-type");
    publish(root, broken);
    assert!(manager.reload("configured").await.is_err());
}

async fn reject_failed_activation(
    application: &Application,
    manager: &Manager,
    root: &Path,
) {
    use composition_host::configuration::{
        CATALOG, ConfigurationCatalogClient,
    };
    let observer = application
        .scope_root("test.schema.failure", vec![CATALOG.into()])
        .await
        .unwrap();
    let catalog = ConfigurationCatalogClient::new(
        observer.require(CATALOG).await.unwrap(),
        observer.context(),
    )
    .unwrap();
    let before = catalog
        .definitions()
        .await
        .unwrap()
        .into_iter()
        .map(|definition| definition.id)
        .collect::<Vec<_>>();
    std::fs::write(
        root.join("configured.lua"),
        "return function(ctx) error('intentional configured activation failure') end",
    )
    .unwrap();
    publish(root, schema());
    assert!(manager.reload("configured").await.is_err());
    let after = catalog
        .definitions()
        .await
        .unwrap()
        .into_iter()
        .map(|definition| definition.id)
        .collect::<Vec<_>>();
    assert_eq!(before, after, "失败的候选不得短暂发布或遗留公共Schema");
    std::fs::write(root.join("configured.lua"), SOURCE).unwrap();
    observer.close().await.unwrap();
}

#[derive(composition_host::Component)]
struct InitializationGate {
    #[input]
    entered: Rc<tokio::sync::Notify>,
    #[input]
    release: Rc<tokio::sync::Notify>,
}
#[composition_compat::component_interface(
    namespace = "configuration_test",
    name = "gate",
    version = 1
)]
impl InitializationGate {
    /// 候选真正进入初始化后暂停，以便并发检视公共Schema目录。
    pub async fn wait(&self) -> composition_compat::Result<()> {
        self.entered.notify_one();
        self.release.notified().await;
        Ok(())
    }
}

#[tokio::test]
async fn candidate_schema_becomes_visible_only_with_the_business_cutover() {
    tokio::task::LocalSet::new()
        .run_until(async {
            use composition_compat::ExportObject;
            use composition_host::configuration::{CATALOG, ConfigurationCatalogClient};
            let application = Application::new();
            test_language::install(&application).await;
            let manager = Manager::install(application.clone(), Tools::default())
                .await
                .unwrap();
            let entered = Rc::new(tokio::sync::Notify::new());
            let release = Rc::new(tokio::sync::Notify::new());
            application
                .install::<InitializationGate>(InitializationGateInputs {
                    entered: entered.clone(),
                    release: release.clone(),
                })
                .await
                .unwrap();
            let observer = application
                .scope_root("test.schema.observer", vec![CATALOG.into()])
                .await
                .unwrap();
            let catalog = ConfigurationCatalogClient::new(
                observer.require(CATALOG).await.unwrap(),
                observer.context(),
            )
            .unwrap();

            let directory = tempfile::tempdir().unwrap();
            let root = directory.path();
            let source = SOURCE.replace(
                "local contract =",
                "ctx:require('configuration_test.gate/v1'):wait()\n    local contract =",
            );
            std::fs::write(root.join("configured.lua"), source).unwrap();
            publish(root, schema());
            let path = manifest(root, json!("committed"));
            let mut document: Value =
                serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            document["requires"] = json!([InitializationGate::interface_id().key()]);
            std::fs::write(&path, serde_json::to_vec(&document).unwrap()).unwrap();
            let loader = manager.clone();
            let pending = tokio::task::spawn_local(async move { loader.load_file(&path).await });
            tokio::time::timeout(std::time::Duration::from_secs(3), entered.notified())
                .await
                .unwrap();
            assert!(
                catalog.definitions().await.unwrap().is_empty(),
                "未提交Schema不能因为候选正在初始化就提前出现在公共目录"
            );
            assert!(
                application
                    .provider("fullassembly.configured/v1")
                    .await
                    .unwrap()
                    .is_none()
            );

            release.notify_one();
            pending.await.unwrap().unwrap();
            assert_eq!(catalog.definitions().await.unwrap().len(), 1);
            assert!(
                application
                    .provider("fullassembly.configured/v1")
                    .await
                    .unwrap()
                    .is_some()
            );
            observer.close().await.unwrap();
            manager.unload("configured").await.unwrap();
            application.shutdown().await.unwrap();
            assert_eq!(application.executor().live_endpoints(), 0);
        })
        .await;
}
