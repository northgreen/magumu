//! 运行中的固定app才构建此模块；不依赖agent或TUI源码类型
use composition_compat::{Contract,InterfaceId,Method,Shape};
use composition_native::{Wire,sdk::{Module,NativeEffect}};
use std::collections::BTreeMap;
fn id(namespace:&str,name:&str)->InterfaceId{InterfaceId{namespace:namespace.into(),name:name.into(),major:1}}
fn module()->Module{
    let model=std::env::var("FIXTURE_KIND").unwrap_or_default()=="model";
    let descriptor=if model{Contract{interface:id("agent","model_64656d6f"),types:BTreeMap::new(),methods:BTreeMap::from([("tokens".into(),Method{arguments:vec![Shape::String],output:Shape::Integer{signed:false,bits:64}}),("generate".into(),Method{arguments:vec![Shape::String,Shape::Object(id("agent","model_observer"))],output:Shape::String})])}}else{Contract{interface:id("late","panel"),types:BTreeMap::new(),methods:BTreeMap::from([("activate".into(),Method{arguments:vec![Shape::Object(id("ui","desktop")),Shape::Object(id("ui","commands"))],output:Shape::Null})])}};
    Module::new(descriptor,move|host,method,mut args|Box::pin(async move{match method.as_str(){
        "tokens"=>{let Wire::String(text)=args.remove(0)else{return Err("text".into())};Ok(NativeEffect::read(Wire::Unsigned(text.len()as u64)))},
        "generate"=>{let observer=match args.remove(1){Wire::Host(capability)=>capability.id,_=>return Err("observer".into())};host.call(observer,"push",vec![Wire::String("{\"kind\":\"Text\",\"value\":\"NATIVE_MODEL_VERSION\"}".into())]).await?;host.call(observer,"push",vec![Wire::String("{\"kind\":\"Finished\"}".into())]).await?;Ok(NativeEffect::read(Wire::String("{\"Ok\":null}".into())))},
        "activate"=>{let Wire::Host(desktop)=args.remove(0)else{return Err("desktop".into())};let Wire::Host(commands)=args.remove(0)else{return Err("commands".into())};let Wire::Host(buffer)=host.call(desktop.id,"attach",vec![Wire::String("late.native.panel".into()),Wire::String("LateNativePanel".into())]).await?else{return Err("buffer".into())};let revision=host.call(buffer.id,"revision",vec![]).await?;host.call(buffer.id,"update",vec![revision,Wire::String("NATIVE_PANEL_VERSION".into())]).await?;host.call(buffer.id,"open",vec![Wire::Bool(false)]).await?;
            let callback=host.object(Contract{interface:id("ui","command_handler"),types:BTreeMap::new(),methods:BTreeMap::from([("invoke".into(),Method{arguments:vec![Shape::String],output:Shape::String})])},move|host,_,_|Box::pin(async move{let revision=host.call(buffer.id,"revision",vec![]).await?;host.call(buffer.id,"update",vec![revision,Wire::String("NATIVE_COMMAND_VERSION".into())]).await?;Ok(NativeEffect::read(Wire::String("NativeCommandComplete".into())))}))?;
            host.call(commands.id,"register",vec![Wire::String("{\"name\":\"/native-probe\",\"usage\":\"\",\"description\":\"动态原生命令\"}".into()),callback]).await?;Ok(NativeEffect::read(Wire::Null))},_=>Err("unknown".into())
    }}))
}
composition_native::export_module!(module);
