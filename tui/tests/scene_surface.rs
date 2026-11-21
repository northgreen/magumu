//! 走真实Buffer/Surface对象更新并检查实际终端单元格，不能只验证纯布局器
use composition_compat::Value;
use next_agent::*;
use next_tui::{
    Bindings,
    components::{DesktopSession, InputAction, appearance},
};
use ratatui::{Terminal, backend::TestBackend, style::Color};
use serde_json::json;
use std::{collections::BTreeMap, rc::Rc};
fn batch(revision: u64, label: &str) -> String {
    json!({"revision":revision,"edits":[{"op":"put","node":{"id":1,"highlight":"sample.title","geometry":{"width":{"kind":"flex","weight":1}},"content":{"kind":"text","runs":[{"text":label}]}}},{"op":"put","node":{"id":2,"geometry":{"width":{"kind":"flex","weight":1}},"content":{"kind":"text","runs":[{"text":"中文右侧"}]}}},{"op":"put","node":{"id":3,"content":{"kind":"row","children":[1,2],"gap":2}}},{"op":"root","id":3}]}).to_string()
}
async fn object(
    scope: &composition_host::Scope,
    parent: &composition_compat::Object,
    method: &str,
    args: Vec<Value>,
) -> composition_compat::Object {
    let Value::Object(object) = scope.call(parent, method, args).await.unwrap() else {
        panic!("object required")
    };
    object
}
async fn prepare(desktop: &DesktopSession) -> ratatui::buffer::Buffer {
    desktop
        .dispatch(InputAction::Prepare {
            width: 120,
            height: 40,
        })
        .await
        .unwrap();
    let mut terminal = Terminal::new(TestBackend::new(120, 40)).unwrap();
    terminal.draw(|frame| desktop.draw(frame)).unwrap();
    terminal.backend().buffer().clone()
}
#[tokio::test]
async fn live_surface_renders_layout_and_colors_come_only_from_separate_theme_capability() {
    tokio::task::LocalSet::new().run_until(async{
        let app=Application::new();let client=start_in_application(app.clone(),Config::demo(),BTreeMap::from([("demo".into(),Rc::new(DemoModel)as Rc<dyn Model>)]),Tools::in_application(app.clone()),Journal::memory(),Snapshot::default()).unwrap();
        let desktop=DesktopSession::mount(&client,Bindings::default()).await.unwrap();
        let owner=app.scope_root("scene.content",vec!["ui.desktop/v1".into(),appearance::HIGHLIGHTS.into()]).await.unwrap();
        let directory=owner.require(appearance::HIGHLIGHTS).await.unwrap();let service=owner.require("ui.desktop/v1").await.unwrap();
        let buffer=object(&owner,&service,"attach",vec![Value::String("sample.scene".into()),Value::String("SCENE PANEL".into())]).await;
        let surface=object(&owner,&buffer,"surface",vec![]).await;
        assert!(owner.call(&surface,"commit",vec![Value::String(batch(0,"HELLO NODE"))]).await.is_err(),"必须先声明高亮组");
        owner.call(&directory,"declare",vec![Value::String(json!([{"name":"sample.title","purpose":"节点标题"}]).to_string())]).await.unwrap();
        owner.call(&surface,"commit",vec![Value::String(batch(0,"HELLO NODE"))]).await.unwrap();
        owner.call(&buffer,"open",vec![Value::Bool(false)]).await.unwrap();
        let initial=prepare(&desktop).await;
        let text=initial.content().iter().map(|cell|cell.symbol()).collect::<String>();assert!(text.contains("HELLO NODE"),"{text}");
        assert!(owner.require(appearance::CONTROL).await.is_err());
        let painter=app.scope_root("independent.theme",vec![appearance::CONTROL.into()]).await.unwrap();let control=painter.require(appearance::CONTROL).await.unwrap();
        let base=desktop.appearance().unwrap().theme().revision;
        for(revision,color,expected)in [(base,"red",Color::Red),(base+1,"green",Color::Green)]{
            painter.call(&control,"replace",vec![Value::Unsigned(revision),Value::String(json!({"groups":{"sample.title":{"kind":"style","foreground":color}}}).to_string())]).await.unwrap();
            let cells=prepare(&desktop).await;assert!(cells.content().iter().any(|cell|cell.symbol()=="H"&&cell.fg==expected));
            let Value::Unsigned(tree_revision)=owner.call(&surface,"revision",vec![]).await.unwrap()else{panic!("revision required")};assert_eq!(tree_revision,1,"换主题不能更新显示树");
        }
        assert!(owner.call(&surface,"commit",vec![Value::String(batch(0,"STALE"))]).await.is_err());
        let Value::String(original)=owner.call(&buffer,"text",vec![]).await.unwrap()else{panic!("text required")};assert!(original.contains("HELLO NODE")&&!original.contains("STALE"));
        let invalid_layout=json!({"revision":1,"edits":[{"op":"put","node":{"id":1,"highlight":"sample.title","geometry":{"width":{"kind":"cells","value":1}},"content":{"kind":"text","runs":[{"text":"x".repeat(131073)}]}}}]}).to_string();
        owner.call(&surface,"commit",vec![Value::String(invalid_layout)]).await.unwrap();
        let old=prepare(&desktop).await.content().iter().map(|cell|cell.symbol()).collect::<String>();
        assert!(old.contains("HELLO NODE"),"排版失败应保留旧画面，不能终止UI：{old}");
        owner.call(&surface,"commit",vec![Value::String(batch(2,"RECOVERED NODE"))]).await.unwrap();
        assert!(prepare(&desktop).await.content().iter().map(|cell|cell.symbol()).collect::<String>().contains("RECOVERED NODE"));
        owner.close().await.unwrap();
        let other=app.scope_root("other",vec![]).await.unwrap();assert!(other.call(&surface,"commit",vec![Value::String(batch(1,"LATE"))]).await.is_err(),"旧Surface拒绝退役后的更新");other.close().await.unwrap();
        assert!(prepare(&desktop).await.content().iter().map(|cell|cell.symbol()).collect::<String>().contains("RECOVERED NODE"),"内容组件退役仍保留最后画面");
        painter.close().await.unwrap();desktop.close().await.unwrap();client.shutdown().await.unwrap();app.shutdown().await.unwrap();assert_eq!(app.executor().live_endpoints(),0);
    }).await
}
