#![cfg(feature = "runtime")]
//! 真实语言后端的隔离VM、准备语义、限额、撤销与调用树回收。
pub mod support;
use magumu_tools_provider::runtime::lua::{
    LuaTools, ReceiptClient, RegistrarClient,
};
use magumu_tools_provider::{Error, Permission, ToolSpec};
use proptest::prelude::*;
use serde_json::json;
use std::rc::Rc;
use support::{Environment, deadline};

async fn install_language(
    app: &composition_host::Application,
) -> composition_host::Service {
    // 测试调度器提供本轮已构建的库；测试本身只加载，保持构建锁归主线程。
    let path = std::env::var_os("COMPOSITION_TEST_LANGUAGE_LIBRARY")
        .expect("设置COMPOSITION_TEST_LANGUAGE_LIBRARY为已构建Lua模块绝对路径");
    // SAFETY: 测试调度器显式授予可信模块路径，库租约随对象保留。
    let library =
        unsafe { composition_native::NativeLibrary::open_versioned(path) }
            .unwrap();
    let scope = app.scope_root("tools.test.language", vec![]).await.unwrap();
    let object = library.object(&app.executor(), scope.context()).unwrap();
    let object =
        composition_host::language::retain(scope, app.executor(), object)
            .unwrap();
    app.provide(
        composition_compat::language::contract("lua", 2),
        move |owner, executor| {
            let object = object.clone();
            Box::pin(async move {
                composition_host::language::discovery(&executor, owner, object)
            })
        },
    )
    .await
    .unwrap()
}
fn spec(name: &str) -> ToolSpec {
    ToolSpec {
        name: name.into(),
        description: "受限纯转换脚本".into(),
        input: json!({"type":"object", "properties": {
            "name":{"type":"string"}
        }, "required":["name"], "additionalProperties":false}),
        output: json!({"type":"object", "properties": {
            "greeting":{"type":"string"}
        }, "required":["greeting"], "additionalProperties":false}),
        generation: 0,
        permission: Permission::Read,
        parallel: true,
        default_policy: None,
    }
}
fn registrar(env: &Environment) -> RegistrarClient {
    let lua = LuaTools::in_application(
        env.application.clone(),
        env.directory.clone(),
    );
    RegistrarClient::new(
        env.ctx.publish(Rc::new(lua.registrar())).unwrap(),
        env.ctx.clone(),
    )
    .unwrap()
}
async fn receipt(
    env: &Environment,
    registrar: &RegistrarClient,
    name: &str,
    source: &str,
) -> ReceiptClient {
    let receipt = deadline(registrar.register(spec(name), source.into()))
        .await
        .unwrap()
        .unwrap();
    ReceiptClient::new(receipt.object, env.ctx.clone()).unwrap()
}
async fn assert_call_tree_reaped(env: &Environment) {
    let snapshot = env.application.runtime().status().await.unwrap();
    assert!(snapshot.fibers.iter().all(|fiber| {
        !matches!(fiber.name.as_str(), "lua-tool-call" | "tool-io")
    }));
}
fn local(future: impl std::future::Future<Output = ()>) {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(tokio::task::LocalSet::new().run_until(future));
}
proptest! {
    #![proptest_config(ProptestConfig::with_cases(4))]
    #[test]
    fn fresh_vm_typed_input_and_registration_revocation(
        name in "[a-z]{1,20}",
    ) {
        local(async {
            let env = Environment::new().await;
            let _backend = install_language(&env.application).await;
            let registrar = registrar(&env);
            let receipt = receipt(&env, &registrar, "lua.greet", concat!(
                "local count=0; return function(args) count=count+1; ",
                "return {greeting=args.name..':'..count} end"
            )).await;
            let generation = receipt.generation().await.unwrap();
            assert!(generation > 0);
            for _ in 0..3 {
                let output = deadline(env.call("lua.greet",
                    json!({"name": name}))).await.unwrap();
                assert_eq!(output["greeting"], format!("{name}:1"));
                assert_call_tree_reaped(&env).await;
            }
            let frozen = env.invocation("lua.greet", json!({"name": name}));
            receipt.revoke().await.unwrap();
            receipt.revoke().await.unwrap();
            assert!(env.directory.snapshot().is_empty());
            assert!(matches!(env.executor.execute(frozen,
                env.capabilities.clone()).await.unwrap(),
                Err(Error::ToolUnavailable(_))));
            env.close().await;
        });
    }
    #[test]
    fn top_level_runs_only_at_execution_and_invalid_output_is_explicit(
        name in "[a-z]{1,20}",
    ) {
        local(async {
            let env = Environment::new().await;
            let _backend = install_language(&env.application).await;
            let registrar = registrar(&env);
            let top = receipt(&env, &registrar, "lua.top", concat!(
                "error('top-level executed'); ",
                "return function(args) return {greeting=args.name} end"
            )).await;
            assert!(matches!(deadline(env.call("lua.top",
                json!({"name": name}))).await, Err(Error::Language { .. })));
            assert_call_tree_reaped(&env).await;
            top.revoke().await.unwrap();
            let wrong = receipt(&env, &registrar, "lua.wrong",
                "return function(args) return {greeting=123} end").await;
            assert!(matches!(deadline(env.call("lua.wrong",
                json!({"name": name}))).await, Err(Error::InvalidOutput(_))));
            assert_call_tree_reaped(&env).await;
            wrong.revoke().await.unwrap();
            let invalid = registrar.register(spec("lua.syntax"),
                "return function(".into()).await.unwrap();
            assert!(matches!(invalid, Err(Error::Language { .. })));
            assert!(env.directory.snapshot().is_empty());
            env.close().await;
        });
    }
    #[test]
    fn instruction_limits_and_restricted_capabilities_release_vm(
        name in "[a-z]{1,20}",
    ) {
        local(async {
            let env = Environment::new().await;
            let _backend = install_language(&env.application).await;
            let registrar = registrar(&env);
            for (tool, source) in [
                ("lua.spin", "return function(args) while true do end end"),
                ("lua.stdout", "return function(args) print(args.name) end"),
                ("lua.io", concat!("return function(args) ",
                    "return io.open(args.name) end")),
                ("lua.resource", concat!("return function(args, ctx) ",
                    "return ctx:call('tools.workspace/v1', nil) end")),
            ] {
                let receipt = receipt(&env, &registrar, tool, source).await;
                let result = deadline(env.call(tool,
                    json!({"name": name}))).await;
                assert!(matches!(result, Err(Error::Language { .. })));
                assert_call_tree_reaped(&env).await;
                receipt.revoke().await.unwrap();
            }
            env.close().await;
        });
    }
}
