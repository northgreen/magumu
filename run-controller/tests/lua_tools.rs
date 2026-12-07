use magumu_run_controller::*;
#[path = "../../test-support/language.rs"]
mod language;
#[path = "../../test-support/tool_provider.rs"]
mod tool_provider;
use serde_json::json;
use tokio_util::sync::CancellationToken;

#[cfg(target_os = "linux")]
fn thread_cpu() -> std::time::Duration {
    let mut value = nix::libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: value指向本线程有效且独占的timespec，内核仅写入该结构。
    let status = unsafe {
        nix::libc::clock_gettime(nix::libc::CLOCK_THREAD_CPUTIME_ID, &mut value)
    };
    assert_eq!(status, 0);
    std::time::Duration::new(
        value.tv_sec.try_into().unwrap(),
        value.tv_nsec.try_into().unwrap(),
    )
}

/// 真实隔离 Lua/C 执行时，宿主等待应挂起；计量线程 CPU，墙钟与进程总 CPU 单独观测。
#[cfg(target_os = "linux")]
#[tokio::test]
async fn isolated_finite_c_call_does_not_busy_poll_the_host_thread() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = Application::new();
            app.start().await.unwrap();
            let _attachments = tool_provider::temporary(&app).await;
            // SAFETY: 只加载本地构建或测试调度器明确固定的可信模块。
            let library = unsafe {
                composition_native::NativeLibrary::open_isolated(
                    language::library_path(),
                    None,
                )
                .await
            }
            .unwrap();
            let scope = app
                .scope_root("test.isolated-language", vec![])
                .await
                .unwrap();
            let object = library
                .object_async(&app.executor(), scope.context())
                .await
                .unwrap();
            let object = composition_host::language::retain(
                scope,
                app.executor(),
                object,
            )
            .unwrap();
            let _backend = app
                .provide(
                    composition_compat::language::contract("lua", 2),
                    move |owner, executor| {
                        let object = object.clone();
                        Box::pin(async move {
                            composition_host::language::discovery(
                                &executor, owner, object,
                            )
                        })
                    },
                )
                .await
                .unwrap();
            let host = LuaTools::in_application(app.clone()).unwrap();
            let tools = Tools::in_application(app.clone());
            let registration = host
                .register(
                    &tools,
                    spec("lua.finite-c"),
                    concat!(
                        "return function(args) local s=string.rep('a',50000);",
                        "string.find(s,'a*Z');return {greeting='done'} end",
                    )
                    .into(),
                )
                .await
                .unwrap();
            let dir = tempfile::tempdir().unwrap();
            let cancel = CancellationToken::new();
            let (progress, _) = tokio::sync::mpsc::channel(4);
            let catalog = tools.snapshot();
            let call = tools.execute(
                &catalog[0],
                ToolContext {
                    subject: magumu_run_controller::ExecutionSubject::Task(2),
                    agent: 1,
                    task: 2,
                    run: 3,
                    workspace: dir.path().into(),
                    cancel: cancel.clone(),
                    progress,
                },
                json!({"name":"finite"}),
            );
            let cpu = thread_cpu();
            let observation = std::time::Duration::from_millis(400);
            tokio::pin!(call);
            tokio::select! {
                result = &mut call => panic!("C调用过早结束: {result:?}"),
                _ = tokio::time::sleep(observation) => {},
            }
            let host_cpu = thread_cpu() - cpu;
            cancel.cancel();
            let result = call.await;
            let status = app.status().await.unwrap();
            assert!(
                status.fibers.iter().all(|fiber| {
                    fiber.name != "lua-tool-call" && fiber.name != "tool-io"
                }),
                "工具返回前必须排空VM及输入输出作用域: {status:?}"
            );
            drop(registration);
            host.close().await.unwrap();
            app.shutdown().await.unwrap();
            library.drain().await.unwrap();
            assert_eq!(library.live_instances(), 0);
            eprintln!(
                "isolated finite C: host_thread_cpu_400ms={:?} result={:?}",
                host_cpu, result,
            );
            // 三秒激活观察可先返回Language；取消观察仍须等待真实core/VM清理。
            assert!(matches!(
                result,
                Err(Error::Cancelled | Error::Language { .. })
            ));
            assert!(host_cpu < std::time::Duration::from_millis(150));
        })
        .await;
}
fn spec(name: &str) -> ToolSpec {
    ToolSpec {
        default_policy: None,
        name: name.into(),
        description: "Lua test".into(),
        input: json!({
            "type": "object",
            "properties": {"name": {"type": "string"}},
            "required": ["name"],
            "additionalProperties": false
        }),
        output: json!({
            "type": "object",
            "properties": {"greeting": {"type": "string"}},
            "required": ["greeting"],
            "additionalProperties": false
        }),
        permission: Permission::Read,
        parallel: true,
        generation: 0,
    }
}
#[tokio::test]
async fn lua_tools_register_at_runtime_and_call_resources_are_reclaimed() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = Application::new();
            // 先创建应用根作用域，再安装工具提供者。
            app.start().await.unwrap();
            let _attachments = tool_provider::temporary(&app).await;
            language::install(&app).await;
            let host = LuaTools::in_application(app.clone()).unwrap();
            let tools = Tools::default();
            let registration = host
                .register(
                    &tools,
                    spec("lua.greet"),
                    concat!(
                        "return function(args) ",
                        "return {greeting='hello '..args.name} end"
                    )
                    .into(),
                )
                .await
                .unwrap();
            let old = tools.snapshot()[0].clone();
            let dir = tempfile::tempdir().unwrap();
            for _ in 0..3 {
                let (tx, _) = tokio::sync::mpsc::channel(4);
                let result = tools
                    .execute(
                        &old,
                        ToolContext {
                            subject: ExecutionSubject::Task(2),
                            agent: 1,
                            task: 2,
                            run: 3,
                            workspace: dir.path().into(),
                            cancel: CancellationToken::new(),
                            progress: tx,
                        },
                        json!({"name":"Rust"}),
                    )
                    .await
                    .unwrap();
                assert_eq!(result, json!({"greeting":"hello Rust"}));
            }
            drop(registration);
            assert!(!tools.available(&old));
            let _new = host
                .register(
                    &tools,
                    spec("lua.greet"),
                    "return function(args) return {greeting='new'} end".into(),
                )
                .await
                .unwrap();
            assert_ne!(old.generation, tools.snapshot()[0].generation);
            host.close().await.unwrap();
            app.shutdown().await.unwrap();
        })
        .await;
}
#[tokio::test]
async fn lua_infinite_loop_is_interrupted_without_blocking_the_runtime_forever()
{
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = Application::new();
            // 先创建应用根作用域，再安装工具提供者。
            app.start().await.unwrap();
            let _attachments = tool_provider::temporary(&app).await;
            language::install(&app).await;
            let host = LuaTools::in_application(app.clone()).unwrap();
            let tools = Tools::default();
            let _registration = host
                .register(
                    &tools,
                    spec("lua.loop"),
                    "return function(args) while true do end end".into(),
                )
                .await
                .unwrap();
            let (tx, _) = tokio::sync::mpsc::channel(4);
            let dir = tempfile::tempdir().unwrap();
            let started = std::time::Instant::now();
            let result = tools
                .execute(
                    &tools.snapshot()[0],
                    ToolContext {
                        subject: magumu_run_controller::ExecutionSubject::Task(
                            2,
                        ),
                        agent: 1,
                        task: 2,
                        run: 3,
                        workspace: dir.path().into(),
                        cancel: CancellationToken::new(),
                        progress: tx,
                    },
                    json!({"name":"Rust"}),
                )
                .await;
            assert!(
                result.unwrap_err().to_string().contains("budget exceeded")
            );
            assert!(started.elapsed() < std::time::Duration::from_secs(3));
            host.close().await.unwrap();
            app.shutdown().await.unwrap();
        })
        .await;
}
