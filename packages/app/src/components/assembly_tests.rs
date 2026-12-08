//! 真实Manager加载JSON完整子图，不能以host协议单测代替生产接线
use super::*;
use composition_compat::assembly::{
    AssemblyDefinition, AssemblyFactory, AssemblyInstance,
};
use composition_compat::{InterfaceId, Method, Shape};
use proptest::prelude::*;

pub(super) fn contract(name: &str) -> Contract {
    Contract {
        interface: InterfaceId {
            namespace: "fullassembly".into(),
            name: name.into(),
            major: 1,
        },
        types: BTreeMap::new(),
        methods: BTreeMap::from([(
            "get".into(),
            Method {
                arguments: vec![],
                output: Shape::String,
            },
        )]),
    }
}

pub(super) fn instance(
    name: &str,
    children: Vec<AssemblyInstance>,
) -> AssemblyInstance {
    let contract = contract(name);
    let source = format!(
        r#"return function(ctx, input)
        return ctx:object(ctx:describe('{}'), {{
            get = function() return input end
        }})
    end"#,
        contract.interface.key()
    );
    AssemblyInstance {
        definition: Box::new(AssemblyDefinition {
            name: name.into(),
            factory: AssemblyFactory {
                backend: "lua".into(),
                version: 2,
                source,
                backend_options: composition_compat::Data::Map(BTreeMap::new()),
                limits: composition_compat::language::Limits::tool(),
            },
            input: Shape::String,
            types: BTreeMap::new(),
            requires: vec![],
            provides: vec![contract],
            children,
        }),
        inputs: Wire::String(format!("input-{name}")),
    }
}

fn config(instance: AssemblyInstance) -> ComponentConfig {
    #[derive(serde::Serialize)]
    struct Input<'a>(
        #[serde(with = "composition_compat::assembly::input_json")] &'a Wire,
    );
    serde_json::from_value(serde_json::json!({
        "name": instance.definition.name,
        "backend": "lua",
        "backend_version": 2,
        "path": "unused",
        "target": {
            "kind": "assembly",
            "definition": instance.definition,
            "inputs": Input(&instance.inputs),
        },
    }))
    .unwrap()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(8))]
    #[test]
    fn manager_dependency_presence_is_preserved(
        present in any::<bool>(),
        required in any::<bool>(),
        value in "[a-z]{1,12}",
    ) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all().build().unwrap();
        runtime.block_on(tokio::task::LocalSet::new().run_until(async move {
            let application = Application::new();
            application.start().await.unwrap();
            test_language::install(&application).await;
            let manager = Manager::install(application.clone(), Tools::default()).await.unwrap();
            let mut consumer = instance("consumer", vec![]);
            let dependency = contract("provider");
            consumer.definition.requires = vec![composition_compat::Requirement {
                target: dependency,
                presence: if required { composition_compat::Presence::Required }
                    else { composition_compat::Presence::Optional },
            }];
            consumer.definition.factory.source = r#"return function(ctx, input)
                local provider = ctx:optional('fullassembly.provider/v1')
                local value = provider and provider:get() or 'absent'
                return ctx:object(ctx:describe('fullassembly.consumer/v1'), {
                    get = function() return value end
                })
            end"#.into();
            let mut manifests = Vec::new();
            if present {
                let mut provider = instance("provider", vec![]);
                provider.inputs = Wire::String(value.clone());
                manifests.push(config(provider));
            }
            manifests.push(config(consumer));
            // 必需提供者放在消费者后面，验证 Manager 的真实拓扑排序。
            if required { manifests.reverse(); }
            let result = manager.install_many(manifests).await;
            if required && !present {
                assert!(matches!(result, Err(Error::ToolUnavailable(ref name))
                    if name.contains("fullassembly.provider/v1")), "{result:?}");
            } else {
                result.unwrap();
                let scope = application.scope_root("reader", vec!["fullassembly.consumer/v1".into()]).await.unwrap();
                let consumer = scope.require("fullassembly.consumer/v1").await.unwrap();
                let actual = consumer.invoke(&scope.context(), "get", vec![]).await.unwrap();
                assert!(matches!(actual, Wire::String(ref actual) if actual == if present { &value } else { "absent" }));
                scope.close().await.unwrap();
            }
            application.shutdown().await.unwrap();
            assert_eq!(application.executor().live_endpoints(), 0);
        }));
    }
}

#[tokio::test]
async fn optional_dependency_does_not_authorize_an_undeclared_name() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let application = Application::new();
            application.start().await.unwrap();
            test_language::install(&application).await;
            let manager =
                Manager::install(application.clone(), Tools::default())
                    .await
                    .unwrap();
            let mut consumer = instance("consumer", vec![]);
            consumer.definition.requires =
                vec![composition_compat::Requirement::optional(contract(
                    "declared",
                ))];
            consumer.definition.factory.source = r#"return function(ctx, input)
            ctx:optional('fullassembly.undeclared/v1')
            return ctx:object(ctx:describe('fullassembly.consumer/v1'), {
                get = function() return input end
            })
        end"#
                .into();
            assert!(manager.load(config(consumer), None).await.is_err());
            assert!(
                application
                    .provider("fullassembly.consumer/v1")
                    .await
                    .unwrap()
                    .is_none()
            );
            application.shutdown().await.unwrap();
            assert_eq!(application.executor().live_endpoints(), 0);
        })
        .await;
}

#[tokio::test]
async fn optional_provider_fingerprint_mismatch_is_reported() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let application = Application::new();
            application.start().await.unwrap();
            test_language::install(&application).await;
            let manager =
                Manager::install(application.clone(), Tools::default())
                    .await
                    .unwrap();
            manager
                .load(config(instance("provider", vec![])), None)
                .await
                .unwrap();
            let mut consumer = instance("consumer", vec![]);
            let mut incompatible = contract("provider");
            incompatible.methods.get_mut("get").unwrap().output = Shape::Null;
            consumer.definition.requires =
                vec![composition_compat::Requirement::optional(incompatible)];
            assert!(manager.load(config(consumer), None).await.is_err());
            assert!(
                application
                    .provider("fullassembly.provider/v1")
                    .await
                    .unwrap()
                    .is_some()
            );
            assert!(
                application
                    .provider("fullassembly.consumer/v1")
                    .await
                    .unwrap()
                    .is_none()
            );
            application.shutdown().await.unwrap();
            assert_eq!(application.executor().live_endpoints(), 0);
        })
        .await;
}

#[tokio::test]
async fn manager_full_assembly_loads_inputs_multiple_exports_and_real_grandchild()
 {
    tokio::task::LocalSet::new()
        .run_until(check_manager_assembly())
        .await;
}

async fn check_manager_assembly() {
    // 准备：宿主先运行，再由既有helper编译并安装外置解释器
    let application = Application::new();
    application.start().await.unwrap();
    test_language::install(&application).await;
    let tools = Tools::default();
    let manager = Manager::install(application.clone(), tools).await.unwrap();
    let directory = tempfile::tempdir().unwrap();
    let mut root = instance(
        "root",
        vec![instance("child", vec![instance("grandchild", vec![])])],
    );
    root.definition.provides.push(contract("shared"));
    root.definition.factory.source = r#"return function(ctx, input)
        local count = 0
        return {
            ctx:object(ctx:describe('fullassembly.root/v1'), {
                get = function() return input .. ':' .. count end
            }),
            ctx:object(ctx:describe('fullassembly.shared/v1'), {
                get = function() count = count + 1; return input .. ':' .. count end
            })
        }
    end"#
        .into();
    let manifest = serde_json::json!({
        "name": "full-assembly",
        "backend": "lua",
        "backend_version": 2,
        "path": "unused",
        "target": {
            "kind": "assembly",
            "definition": root.definition,
            "inputs": "root-value",
        },
    });
    let path = directory.path().join("assembly.json");
    std::fs::write(&path, manifest.to_string()).unwrap();

    // 触发：仅通过app Manager真实清单入口，不直接调用host prepare
    manager.load_file(&path).await.unwrap();
    let reader = application
        .provider("fullassembly.root/v1")
        .await
        .unwrap()
        .unwrap();
    let writer = application
        .provider("fullassembly.shared/v1")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(reader, writer);
    let scope = application
        .scope_root(
            "caller",
            vec![
                "fullassembly.root/v1".into(),
                "fullassembly.shared/v1".into(),
                "fullassembly.grandchild/v1".into(),
            ],
        )
        .await
        .unwrap();
    let read = scope.require("fullassembly.root/v1").await.unwrap();
    let write = scope.require("fullassembly.shared/v1").await.unwrap();
    assert!(
        matches!(write.invoke(&scope.context(), "get", vec![]).await.unwrap(), Wire::String(value) if value == "root-value:1")
    );
    assert!(
        matches!(read.invoke(&scope.context(), "get", vec![]).await.unwrap(), Wire::String(value) if value == "root-value:1")
    );
    let grand = scope.require("fullassembly.grandchild/v1").await.unwrap();
    assert!(
        matches!(grand.invoke(&scope.context(), "get", vec![]).await.unwrap(), Wire::String(value) if value == "input-grandchild")
    );
    let snapshot = application.status().await.unwrap();
    let child = snapshot
        .fibers
        .iter()
        .find(|status| status.name == "child")
        .unwrap();
    let grandchild = snapshot
        .fibers
        .iter()
        .find(|status| status.name == "grandchild")
        .unwrap();
    assert_eq!(child.parent, Some(reader.fiber));
    assert_eq!(grandchild.parent, Some(child.id));

    // 回收：旧句柄不可继续调用，所有真实后代随根退役
    scope.close().await.unwrap();
    manager.unload("full-assembly").await.unwrap();
    let observer = application.scope_root("observer", vec![]).await.unwrap();
    assert!(
        read.invoke(&observer.context(), "get", vec![])
            .await
            .is_err()
    );
    observer.close().await.unwrap();
    application.shutdown().await.unwrap();
    assert_eq!(application.executor().live_endpoints(), 0);
}
