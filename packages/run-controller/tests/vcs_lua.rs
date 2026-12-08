use composition_compat::{
    ComponentValue, Contract, Definition, ExportObject, InterfaceId, Loader,
    Method,
};
use composition_core::View;
use magumu_run_controller::{Application, protocol::PathValue};
use magumu_tools_provider::vcs;
use std::{collections::BTreeMap, process::Command};
#[path = "fixtures/vcs_provider.rs"]
mod vcs_provider;

#[tokio::test]
async fn lua_uses_the_same_typed_repository_handle_and_readonly_permissions() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let application = Application::new();
            application.start().await.unwrap();
            vcs_provider::install(&application).await;
            let mut types = BTreeMap::new();
            let path = PathValue::shape(&mut types);
            let output = vcs::Result::<vcs::Status>::shape(&mut types);
            let contract = Contract {
                interface: InterfaceId {
                    namespace: "test".into(),
                    name: "vcs_proxy".into(),
                    major: 1,
                },
                types,
                methods: BTreeMap::from([(
                    "status".into(),
                    Method {
                        arguments: vec![path],
                        output,
                    },
                )]),
            };
            let interface = application.interfaces().declare_contract(contract).unwrap();
            let mut loader = Loader::new(application.executor(), application.interfaces());
            loader.backend("lua", composition_lua::LuaJit).unwrap();
            let source = r#"return function(ctx)
            local directory = ctx:require('vcs.directory/v1')
            local allowed = pcall(function()
                return ctx:require('vcs.writable_directory/v1')
            end)
            assert(not allowed, 'readonly component acquired writer')
            local proxy = ctx:object(ctx:describe('test.vcs_proxy/v1'), {
                status = function(args)
                    local opened = directory:open(args[1])
                    assert(opened.case == 'ok')
                    assert(opened.value.case == 'some')
                    local repository = opened.value.value
                    local can_write = pcall(function()
                        return repository:commit('forbidden')
                    end)
                    assert(not can_write, 'read handle acquired a mutation method')
                    return repository:status()
                end
            })
            ctx:provide('test.vcs_proxy/v1', function() return proxy end)
        end"#;
            let provider = application
                .mount(
                    loader
                        .load(Definition {
                            name: "vcs-readonly-lua".into(),
                            backend: "lua".into(),
                            source: source.into(),
                            inject: vec![vcs::DIRECTORY.into()],
                            provide: vec![interface.clone()],
                        })
                        .unwrap(),
                    View::default(),
                )
                .await
                .unwrap();
            let temp = tempfile::tempdir().unwrap();
            let output = Command::new("git")
                .arg("init")
                .current_dir(temp.path())
                .output()
                .unwrap();
            assert!(output.status.success());
            let scope = application
                .scope("vcs.lua-consumer", vec![interface.clone()])
                .await
                .unwrap();
            let object = scope.require(&interface).await.unwrap();
            let value = object
                .invoke(
                    &scope.context(),
                    "status",
                    vec![
                        PathValue::from(temp.path().to_owned())
                            .into_value()
                            .unwrap(),
                    ],
                )
                .await
                .unwrap();
            let status = vcs::Result::<vcs::Status>::from_value(value)
                .unwrap()
                .unwrap();
            assert_eq!(status.kind, vcs::Kind::Git);
            assert_eq!(status.commit, None);
            assert!(!status.dirty);
            assert_eq!(
                vcs::Repository::contract().interface.key(),
                "vcs.repository/v1"
            );
            scope.close().await.unwrap();
            application.retire(provider).await.unwrap();
            application.shutdown().await.unwrap();
            assert_eq!(application.executor().live_endpoints(), 0);
        })
        .await;
}
