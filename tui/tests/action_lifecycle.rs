use composition_compat::{Contract, Effect, InterfaceId, Method, Object, Shape, Value};
use next_agent::*;
use next_tui::{
    Bindings,
    components::{DesktopSession, InputAction, action_registry},
    keymap::parse_key,
};
use std::{cell::Cell, collections::BTreeMap, rc::Rc};
#[tokio::test]
async fn external_actions_validate_arguments_do_not_block_keys_and_report_busy() {
    tokio::task::LocalSet::new().run_until(async{
        let app=Application::new();let client=start_in_application(app.clone(),Config::demo(),BTreeMap::from([("demo".into(),Rc::new(DemoModel)as Rc<dyn Model>)]),Tools::in_application(app.clone()),Journal::memory(),Snapshot::default()).unwrap();let dir=tempfile::tempdir().unwrap();client.command(Command::CreateAgent{name:"lifecycle".into(),role:"reviewer".into(),model:"demo".into(),workspace:dir.path().into()}).await.unwrap();let desktop=DesktopSession::mount(&client,Bindings::default()).await.unwrap();
        let count=Rc::new(Cell::new(0));let calls=count.clone();let descriptor=Contract{interface:InterfaceId{namespace:"test".into(),name:"actions".into(),major:1},types:BTreeMap::new(),methods:BTreeMap::from([("ready".into(),Method{arguments:vec![],output:Shape::Null})])};
        app.provide_in(&desktop.owner_context(),descriptor.clone(),vec![action_registry::INTERFACE.into()],move|owner,executor|{let descriptor=descriptor.clone();let calls=calls.clone();Box::pin(async move{
            let registry=owner.require_object(action_registry::INTERFACE).await?;
            let handler=Object::export(&executor,owner.clone(),action_registry::handler_contract(),move|_,_,_|{let calls=calls.clone();Box::pin(async move{calls.set(calls.get()+1);tokio::time::sleep(std::time::Duration::from_millis(150)).await;Ok(Effect::read(Value::String("外部动作完成".into())))})})?;
            registry.invoke(&owner,"register",vec![Value::String(serde_json::to_string(&action_registry::Descriptor{id:"example.slow".into(),description:"slow".into(),version:1,parameters:Shape::String,types:BTreeMap::new()}).unwrap()),Value::Object(handler)]).await?;
            Object::export(&executor,owner,descriptor,|_,_,_|Box::pin(async{Ok(Effect::read(Value::Null))}))
        })}).await.unwrap();
        assert!(desktop.dispatch(InputAction::Invoke{action:"example.slow".into(),args:serde_json::json!(1)}).await.is_err());assert_eq!(count.get(),0);
        desktop.dispatch(InputAction::ConfigureKeymap(serde_json::from_str(r#"{"version":1,"global":[{"keys":["F2"],"action":"example.slow","args":"request"}]}"#).unwrap())).await.unwrap();
        desktop.dispatch(InputAction::Key(parse_key("F2").unwrap())).await.unwrap();
        tokio::time::timeout(std::time::Duration::from_millis(100),desktop.dispatch(InputAction::Key(parse_key("a").unwrap()))).await.unwrap().unwrap();
        assert!(desktop.dispatch(InputAction::Key(parse_key("F2").unwrap())).await.is_err());
        tokio::time::timeout(std::time::Duration::from_secs(2),async{loop{if desktop.inspect().await.unwrap().message=="外部动作完成"{break;}tokio::task::yield_now().await;}}).await.unwrap();
        assert_eq!(count.get(),1);assert!(desktop.inspect().await.unwrap().buffers.iter().any(|buffer|buffer.text=="a"));
        assert!(desktop.dispatch(InputAction::Invoke{action:"example.slow@2".into(),args:serde_json::json!("request")}).await.is_err());
        desktop.dispatch(InputAction::Key(parse_key("Ctrl+c").unwrap())).await.unwrap();
        desktop.dispatch(InputAction::Key(parse_key("F2").unwrap())).await.unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(1),async{while count.get()<2{tokio::task::yield_now().await;}}).await.unwrap();
        desktop.dispatch(InputAction::Key(parse_key("Ctrl+c").unwrap())).await.unwrap();
        assert!(desktop.inspect().await.unwrap().message.contains("已取消动作等待"));
        assert!(desktop.dispatch(InputAction::Key(parse_key("F2").unwrap())).await.is_err(),"取消等待不能绕过仍在执行的动作互斥");
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        assert!(desktop.inspect().await.unwrap().message.contains("已取消动作等待"));
        desktop.close().await.unwrap();app.shutdown().await.unwrap();assert_eq!(app.executor().live_endpoints(),0);
    }).await;
}
