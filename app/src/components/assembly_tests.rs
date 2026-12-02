//! 真实Manager加载JSON完整子图，不能以host协议单测代替生产接线
use super::*;
use composition_compat::assembly::{
    AssemblyDefinition, AssemblyFactory, AssemblyInstance,
};
use composition_compat::{InterfaceId, Method, Shape};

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
