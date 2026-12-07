#![cfg(all(feature = "runtime", target_os = "linux"))]
//! 隔离语言后端的真实有限C调用：取消后排空VM，宿主等待保持低CPU。
pub mod support;
use magumu_tools_provider::runtime::lua::{
    LuaTools, ReceiptClient, RegistrarClient,
};
use magumu_tools_provider::{Error, Permission, ToolSpec};
use proptest::prelude::*;
use serde_json::json;
use std::{rc::Rc, time::Duration};
use support::Environment;

fn thread_cpu() -> Duration {
    let mut value = nix::libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: value是本线程独占的有效timespec存储。
    let result = unsafe {
        nix::libc::clock_gettime(nix::libc::CLOCK_THREAD_CPUTIME_ID, &mut value)
    };
    assert_eq!(result, 0);
    Duration::new(
        value.tv_sec.try_into().unwrap(),
        value.tv_nsec.try_into().unwrap(),
    )
}
proptest! {
    #![proptest_config(ProptestConfig::with_cases(2))]
    #[test]
    fn finite_c_cancel_drains_the_owned_tree(size in 49_000u32..51_000) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all().build().unwrap();
        runtime.block_on(tokio::task::LocalSet::new().run_until(async {
            let env = Environment::new().await;
            let path = std::env::var_os("COMPOSITION_TEST_LANGUAGE_LIBRARY")
                .expect("设置COMPOSITION_TEST_LANGUAGE_LIBRARY为可信Lua库");
            // SAFETY: 测试调度器提供可信模块，所有实例关闭后才drain代码租约。
            let library = unsafe {
                composition_native::NativeLibrary::open_isolated(
                    std::path::PathBuf::from(path), None).await
            }.unwrap();
            let owner = env.application.scope_root("test.isolated-language",
                vec![]).await.unwrap();
            let object = library.object_async(&env.application.executor(),
                owner.context()).await.unwrap();
            let object = composition_host::language::retain(owner,
                env.application.executor(), object).unwrap();
            let _backend = env.application.provide(
                composition_compat::language::contract("lua", 2),
                move |owner, executor| {
                    let object = object.clone();
                    Box::pin(async move {
                        composition_host::language::discovery(&executor,
                            owner, object)
                    })
                }).await.unwrap();
            let lua = LuaTools::in_application(env.application.clone(),
                env.directory.clone());
            let registrar = RegistrarClient::new(env.ctx.publish(Rc::new(
                lua.registrar())).unwrap(), env.ctx.clone()).unwrap();
            let spec = ToolSpec { name: "lua.finite-c".into(),
                description: "有限同步C调用的取消回收".into(),
                input: json!({"type":"object"}),
                output: json!({"type":"object"}), generation: 0,
                permission: Permission::Read, parallel: true,
                default_policy: None,
            };
            let source = format!(concat!(
                "return function(args) local s=string.rep('a',{});",
                "string.find(s,'a*Z');return {{greeting='done'}} end"
            ), size);
            let receipt = registrar.register(spec, source)
                .await.unwrap().unwrap();
            let receipt = ReceiptClient::new(receipt.object,
                env.ctx.clone()).unwrap();
            let (pending, signal) = env.cancelled_call("lua.finite-c",
                json!({})).await;
            let cpu = thread_cpu();
            tokio::time::sleep(Duration::from_millis(400)).await;
            let host_cpu = thread_cpu() - cpu;
            signal.cancel.cancel();
            let result = tokio::time::timeout(Duration::from_secs(60), pending)
                .await.expect("有限C调用必须真实排空").unwrap();
            assert!(matches!(result,
                Err(Error::Cancelled | Error::Language { .. })));
            assert!(host_cpu < Duration::from_millis(150));
            let snapshot = env.application.runtime().status().await.unwrap();
            assert!(snapshot.fibers.iter().all(|fiber| {
                !matches!(fiber.name.as_str(), "lua-tool-call" | "tool-io")
            }));
            receipt.revoke().await.unwrap();
            env.close().await;
            library.drain().await.unwrap();
            assert_eq!(library.live_instances(), 0);
        }));
    }
}
