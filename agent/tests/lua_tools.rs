use next_agent::*;
#[path = "../../test-support/language.rs"]
mod language;
use serde_json::json;
use tokio_util::sync::CancellationToken;
fn spec(name: &str) -> ToolSpec {
    ToolSpec {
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
            language::install(&app).await;
            let host = LuaTools::in_application(app.clone()).unwrap();
            let tools = Tools::default();
            let registration = host
                .register(
                    &tools,
                    spec("lua.greet"),
                    "return function(args) return {greeting='hello '..args.name} end".into(),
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
async fn lua_infinite_loop_is_interrupted_without_blocking_the_runtime_forever() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = Application::new();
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
            assert!(result.unwrap_err().to_string().contains("budget exceeded"));
            assert!(started.elapsed() < std::time::Duration::from_secs(3));
            host.close().await.unwrap();
            app.shutdown().await.unwrap();
        })
        .await;
}
