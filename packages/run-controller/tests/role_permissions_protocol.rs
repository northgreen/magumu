//! Role v3 在 Rust、真实 Lua 和晚编译 C ABI 模块保持同形。
use composition_compat::{ComponentValue, Definition, Loader};
use magumu_run_controller::{
    AgentSettings, Application, Role, Task, TaskState,
};
use serde_json::json;
use std::path::Path;
#[path = "../../compat-native/tests/dynamic/fixture.rs"]
mod fixture;
#[path = "fixtures/role_module.rs"]
mod role_module;

#[tokio::test]
async fn role_rules_roundtrip_through_real_lua() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = Application::new();
            app.start().await.unwrap();
            let interface = app
                .interfaces()
                .declare_contract(role_module::contract())
                .unwrap();
            let mut loader = Loader::new(app.executor(), app.interfaces());
            loader.backend("lua", composition_lua::LuaJit).unwrap();
            let source = format!(
                r#"return function(ctx)
            local service = ctx:object(ctx:describe('{interface}'), {{
                echo = function(args) return args[1] end,
                task = function(args) return args[1] end,
                error = function(args) return args[1] end
            }})
            ctx:provide('{interface}', function() return service end)
        end"#
            );
            let component = app
                .mount(
                    loader
                        .load(Definition {
                            name: "role-permissions-lua".into(),
                            backend: "lua".into(),
                            source,
                            inject: vec![],
                            provide: vec![interface],
                        })
                        .unwrap(),
                    composition_core::View::default(),
                )
                .await
                .unwrap();
            exercise(&app).await;
            app.retire(component).await.unwrap();
            app.shutdown().await.unwrap();
            assert_eq!(app.executor().live_endpoints(), 0);
        })
        .await;
}

#[test]
fn fixed_host_roundtrips_role_rules_through_real_c_abi() {
    let mut fixture = fixture::Fixture::new();
    let source = format!(
        "{}\ncomposition_native::export_module!(module);",
        include_str!("fixtures/role_module.rs")
    );
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let (path, _) = fixture.build_with_dependencies(
        "role_permissions",
        &source,
        &format!("magumu_run_controller={{path={root:?}}}"),
    );
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(tokio::task::LocalSet::new().run_until(async {
            let app = Application::new();
            app.start().await.unwrap();
            // SAFETY: 本测试生成的可信模块，全部对象在卸载之前排空。
            let library = unsafe {
                composition_native::NativeLibrary::open_versioned(path)
            }
            .unwrap();
            assert_eq!(library.contract(), &role_module::contract());
            let interface = app
                .interfaces()
                .declare_contract(library.contract().clone())
                .unwrap();
            let mut loader = Loader::new(app.executor(), app.interfaces());
            loader.backend("role-native", library.clone()).unwrap();
            let component = app
                .mount(
                    loader
                        .load(Definition {
                            name: "role-permissions-native".into(),
                            backend: "role-native".into(),
                            source: String::new(),
                            inject: vec![],
                            provide: vec![interface],
                        })
                        .unwrap(),
                    composition_core::View::default(),
                )
                .await
                .unwrap();
            exercise(&app).await;
            app.retire(component).await.unwrap();
            app.shutdown().await.unwrap();
            drop(loader);
            assert_eq!(library.live_instances(), 0);
            assert!(library.try_close().is_ok());
            assert_eq!(app.executor().live_endpoints(), 0);
        }));
    let directory = fixture.directory().to_owned();
    drop(fixture);
    assert!(!directory.exists());
}

async fn exercise(app: &Application) {
    let interface = role_module::contract().interface.key();
    let scope = app
        .scope("test.role-permissions", vec![interface.clone()])
        .await
        .unwrap();
    let object = scope.require(&interface).await.unwrap();
    let mut role = AgentSettings::demo().roles[0].clone();
    role.permissions = serde_json::from_value(json!([{
        "id": "protect-generated", "tool": "fs.patch", "effect": "conditional_deny",
        "condition": {"kind": "any", "fields": [{
            "path": ["arguments", "replacement"],
            "test": {"op": "regex", "value": "^secret"},
        }]},
    }]))
    .unwrap();
    let output = scope
        .call(&object, "echo", vec![role.clone().into_value().unwrap()])
        .await
        .unwrap();
    assert_eq!(Role::from_value(output).unwrap(), role);
    let error = magumu_run_controller::Error::PermissionRejected(
        magumu_run_controller::permission::PermissionDenied {
            kind: magumu_run_controller::permission::DenialKind::FieldRule,
            revision: 7,
            rule: Some(role.permissions[0].id.clone()),
            source: magumu_run_controller::permission::DenialSource::Role,
        },
    );
    let output = scope
        .call(&object, "error", vec![error.clone().into_value().unwrap()])
        .await
        .unwrap();
    assert_eq!(
        magumu_run_controller::Error::from_value(output).unwrap(),
        error
    );
    let task = Task {
        budget: Default::default(),
        usage: Default::default(),
        completion: None,
        acceptance: "恢复后保留来源拒绝".into(),
        parent: None,
        dependencies: vec![],
        execution: magumu_run_controller::Execution {
            id: 19,
            blocks: vec![],
            title: "冻结交接域".into(),
            assigned: Some(2),
            state: TaskState::Running,
            revision: 4,
            lease: 2,
            attempts: vec![11],
            result: None,
            error: None,
            authority: None,
            ceiling: Some(role.clone()),
            handoff_ceilings: [(11, role)].into(),
        },
    };
    let output = scope
        .call(&object, "task", vec![task.clone().into_value().unwrap()])
        .await
        .unwrap();
    assert_eq!(
        serde_json::to_value(Task::from_value(output).unwrap()).unwrap(),
        serde_json::to_value(task).unwrap()
    );
    scope.close().await.unwrap();
}
