//! 真实core调用验证声明/配色权限分离及退役回收；不以纯解析测试替代组件生命周期
use composition_compat::Value;
use composition_host::Application;
use next_tui::components::appearance::{self, CONTROL, HIGHLIGHTS, THEME};
use serde_json::json;
#[tokio::test]
async fn declaration_and_theme_are_separate_capabilities_and_failed_updates_preserve_style() {
    tokio::task::LocalSet::new().run_until(async{
        let app=Application::new();app.start().await.unwrap();let root=app.scope_root("appearance.root",vec![]).await.unwrap();let(changes,_)=tokio::sync::watch::channel(0);
        let appearance=appearance::install(&app,&root.context(),changes).await.unwrap();
        let component=app.scope_root("content",vec![HIGHLIGHTS.into(),THEME.into()]).await.unwrap();
        let directory=component.require(HIGHLIGHTS).await.unwrap();let public_theme=component.require(THEME).await.unwrap();
        assert!(component.require(CONTROL).await.is_err(),"读取主题不能获得配色控制");
        let invalid=json!([{"name":"sample.title","purpose":"标题","foreground":"red"}]);assert!(component.call(&directory,"declare",vec![Value::String(invalid.to_string())]).await.is_err());
        component.call(&directory,"declare",vec![Value::String(json!([{"name":"sample.title","purpose":"标题"}]).to_string())]).await.unwrap();
        assert!(appearance.groups(component.context().identity()).contains("sample.title"));
        let Value::String(snapshot)=component.call(&directory,"snapshot",vec![]).await.unwrap()else{panic!("snapshot required")};assert_eq!(serde_json::from_str::<serde_json::Value>(&snapshot).unwrap()["unassigned"],json!(["sample.title"]));
        let colors=app.scope_root("theme.provider",vec![CONTROL.into()]).await.unwrap();let writer=colors.require(CONTROL).await.unwrap();
        let theme=json!({"palette":{"accent":"#76d7b4"},"groups":{"sample.title":{"kind":"style","foreground":"accent","add":["bold"]}}});
        colors.call(&writer,"replace",vec![Value::Unsigned(0),Value::String(theme.to_string())]).await.unwrap();let before=appearance.theme();assert_eq!(before.revision,1);assert!(before.assigned("sample.title"));
        assert!(colors.call(&writer,"replace",vec![Value::Unsigned(0),Value::String(theme.to_string())]).await.is_err(),"旧revision不能覆盖主题");
        let invalid=json!({"groups":{"a":{"kind":"link","group":"a"}}});assert!(colors.call(&writer,"replace",vec![Value::Unsigned(1),Value::String(invalid.to_string())]).await.is_err());assert!(std::sync::Arc::ptr_eq(&before,&appearance.theme()));
        let identity=component.context().identity();component.close().await.unwrap();assert!(appearance.groups(identity).is_empty(),"内容组件退役撤销组声明");
        assert!(appearance.theme().assigned("sample.title"),"声明与配色生命周期不能互相删除");
        let fresh=app.scope_root("fresh",vec![THEME.into()]).await.unwrap();assert!(fresh.call(&public_theme,"replace",vec![Value::Unsigned(1),Value::String(theme.to_string())]).await.is_err());fresh.close().await.unwrap();
        colors.close().await.unwrap();root.close().await.unwrap();app.shutdown().await.unwrap();assert_eq!(app.executor().live_endpoints(),0);
    }).await
}
