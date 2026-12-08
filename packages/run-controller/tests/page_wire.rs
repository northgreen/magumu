//! 同一个分页Data夹具跨原生协议及Lua工具边界保留完整性和坐标。
use composition_compat::ComponentValue;
use magumu_run_controller::*;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
#[path = "../../test-support/language.rs"]
mod language;
#[path = "../../test-support/tool_provider.rs"]
mod tool_provider;

fn fixture() -> Value {
    serde_json::from_str(include_str!("fixtures/tool_page.json")).unwrap()
}

#[test]
fn native_tool_output_preserves_page_data_and_unknown_partial() {
    let output = ToolOutput::from(fixture());
    let wire = output.clone().into_value().unwrap();
    assert_eq!(ToolOutput::from_value(wire).unwrap(), output);
    assert!(output.value["legacy_unknown"].get("complete").is_none());
}

#[tokio::test]
async fn lua_tool_preserves_same_page_fixture() {
    tokio::task::LocalSet::new().run_until(lua_page()).await;
}

async fn lua_page() {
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
            ToolSpec {
                name: "lua.page".into(),
                description: "分页契约往返".into(),
                input: json!({"type": "object"}),
                output: json!({"type": "object"}),
                generation: 0,
                permission: Permission::Read,
                parallel: true,
                default_policy: None,
            },
            "return function(args) return args end".into(),
        )
        .await
        .unwrap();
    let root = tempfile::tempdir().unwrap();
    let (progress, _) = tokio::sync::mpsc::channel(4);
    let actual = tools
        .execute(
            &tools.snapshot()[0],
            ToolContext {
                subject: magumu_run_controller::ExecutionSubject::Task(2),
                agent: 1,
                task: 2,
                run: 3,
                workspace: root.path().into(),
                cancel: CancellationToken::new(),
                progress,
            },
            fixture(),
        )
        .await
        .unwrap();
    assert_eq!(actual, fixture());
    drop(registration);
    host.close().await.unwrap();
    app.shutdown().await.unwrap();
}
