//! 未知API type，独立编译后由已运行宿主发现，不依赖agent的Rust类型
use composition_compat::{Contract,InterfaceId,Method,Shape};
use composition_native::{Wire,sdk::{Module,NativeEffect}};
use std::collections::BTreeMap;
fn id(name:&str)->InterfaceId{InterfaceId{namespace:"api".into(),name:name.into(),major:1}}
fn method(arguments:Vec<Shape>,output:Shape)->Method{Method{arguments,output}}
fn module()->Module{
 let name=format!("adapter_{}","late-native".as_bytes().iter().map(|byte|format!("{byte:02x}")).collect::<String>());
 let contract=Contract{interface:id(&name),types:BTreeMap::new(),methods:BTreeMap::from([("describe".into(),method(vec![],Shape::String)),("open".into(),method(vec![Shape::String],Shape::Object(id("model_client"))))])};
 Module::new(contract,|host,name,mut args|Box::pin(async move{
 if name=="describe"{return Ok(NativeEffect::read(Wire::String(r#"{"capabilities":{"input":["text"],"tools":true,"token_count":"conservative","authentication":[]},"options":{"type":"object","additionalProperties":false},"parameters":{"type":"object","properties":{"temperature":{"type":"number"}},"additionalProperties":false}}"#.into())));}
 let Wire::String(input)=args.remove(0)else{return Err("open request".into())};let settings:serde_json::Value=serde_json::from_str(&input).map_err(|error|error.to_string())?;
 let remote=settings["model"]["model"].as_str().ok_or("remote model")?.to_owned();
 let descriptor=Contract{interface:id("model_client"),types:BTreeMap::new(),methods:BTreeMap::from([("tokens".into(),method(vec![Shape::String],Shape::Integer{signed:false,bits:64})),("generate".into(),method(vec![Shape::String,Shape::Object(InterfaceId{namespace:"agent".into(),name:"model_observer".into(),major:1})],Shape::String))])};
 let object=host.object(descriptor,move|host,name,mut args|{let remote=remote.clone();Box::pin(async move{
 if name=="tokens"{let Wire::String(text)=args.remove(0)else{return Err("text".into())};return Ok(NativeEffect::read(Wire::Unsigned(text.len()as u64)));}
 let Wire::String(request)=args.remove(0)else{return Err("generate request".into())};let request:serde_json::Value=serde_json::from_str(&request).map_err(|error|error.to_string())?;if request["output_limit"]!=1024{return Err("model output limit not applied".into());}
 let Wire::Host(observer)=args.remove(0)else{return Err("observer".into())};
 let text=format!("NATIVE_MODEL_VERSION:{remote}");
 host.call(observer.id,"push",vec![Wire::String(serde_json::json!({"kind":"Text","value":text}).to_string())]).await?;
 host.call(observer.id,"push",vec![Wire::String("{\"kind\":\"Finished\"}".into())]).await?;
 Ok(NativeEffect::read(Wire::String("{\"Ok\":null}".into())))
 })})?;Ok(NativeEffect::read(object))
 }))
}
composition_native::export_module!(module);
