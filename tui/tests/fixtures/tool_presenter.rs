//! 宿主已运行后编译；只依赖稳定跨语言协议，不链接agent或TUI
use composition_compat::{Contract,InterfaceId,Method,Shape};
use composition_native::{sdk::{Module,NativeEffect},Wire};
use std::collections::BTreeMap;
fn id(name:&str)->InterfaceId{InterfaceId{namespace:"ui".into(),name:name.into(),major:1}}
fn module()->Module{
    let contract=Contract{interface:InterfaceId{namespace:"late".into(),name:"presenter".into(),major:1},types:BTreeMap::new(),methods:BTreeMap::from([("activate".into(),Method{arguments:vec![Shape::Object(id("tool_presenters")),Shape::Dynamic],output:Shape::Null})])};
    Module::new(contract,|host,_,mut args|Box::pin(async move{
        let Wire::Host(registry)=args.remove(0)else{return Err("registry capability required".into())};
        let tool=args.remove(0);
        let handler=host.object(Contract{interface:id("tool_presenter"),types:BTreeMap::new(),methods:BTreeMap::from([("project".into(),Method{arguments:vec![Shape::String],output:Shape::String})])},|_,_,_|Box::pin(async{
            Ok(NativeEffect::read(Wire::String(r#"{"lines":[{"spans":[{"text":"NATIVE_DISPLAY_VERSION"}]}]}"#.into())))
        }))?;
        host.call(registry.id,"register",vec![Wire::String(r#"REGISTRATION_JSON"#.into()),tool,handler]).await?;
        Ok(NativeEffect::read(Wire::Null))
    }))
}
composition_native::export_module!(module);
