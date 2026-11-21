//! 固定app运行后独立编译；不依赖agent/TUI的Rust类型
use composition_compat::{Contract,InterfaceId,Method,Shape};
use composition_native::{Wire,sdk::{Module,NativeEffect}};
use std::collections::BTreeMap;
fn id(namespace:&str,name:&str)->InterfaceId{InterfaceId{namespace:namespace.into(),name:name.into(),major:1}}
fn method(arguments:Vec<Shape>,output:Shape)->Method{Method{arguments,output}}
fn module()->Module{
    let model=std::env::var("FIXTURE_KIND").unwrap_or_default()=="model";
    let methods=if model{BTreeMap::from([
        ("tokens".into(),method(vec![Shape::String],Shape::Integer{signed:false,bits:64})),
        ("generate".into(),method(vec![Shape::String,Shape::Object(id("agent","model_observer"))],Shape::String))
    ])}else{BTreeMap::from([
        ("activate".into(),method(vec![Shape::Object(id("ui","desktop")),Shape::Object(id("ui","commands"))],Shape::Null)),
        ("activate_keys".into(),method(vec![Shape::Object(id("ui","desktop")),Shape::Object(id("ui","actions"))],Shape::Null)),
        ("activate_scene".into(),method(vec![Shape::Object(id("ui","desktop")),Shape::Object(id("ui","actions")),Shape::Object(id("ui","highlights"))],Shape::Null))
    ])};
    let descriptor=Contract{interface:if model{id("agent","model_64656d6f")}else{id("late","panel")},types:BTreeMap::new(),methods};
    Module::new(descriptor,move|host,name,mut args|Box::pin(async move{
        match name.as_str(){
            "activate_scene" => {
                let Wire::Host(desktop) = args.remove(0) else { return Err("desktop".into()) };
                let Wire::Host(actions) = args.remove(0) else { return Err("actions".into()) };
                let Wire::Host(highlights) = args.remove(0) else { return Err("highlights".into()) };
                host.call(highlights.id,"declare",vec![Wire::String(r#"[{"name":"ui.title","purpose":"原生节点标题"}]"#.into())]).await?;
                let Wire::Host(buffer) = host.call(desktop.id,"attach",vec![Wire::String("late.native.scene".into()),Wire::String("NativeSceneWindow".into())]).await? else { return Err("buffer".into()) };
                let handler = host.object(Contract {
                    interface:id("ui","action_handler"),types:BTreeMap::new(),
                    methods:BTreeMap::from([("invoke".into(),method(vec![Shape::String],Shape::String))]),
                }, move|_,_,_|Box::pin(async{Ok(NativeEffect::read(Wire::String("NativeNodeClicked".into())))}))?;
                host.call(actions.id,"register",vec![Wire::String(r#"{"id":"late.scene.click","description":"原生节点点击","version":1,"parameters":{"kind":"String"}}"#.into()),handler]).await?;
                let Wire::Host(surface) = host.call(buffer.id,"surface",vec![]).await? else { return Err("surface".into()) };
                host.call(surface.id,"commit",vec![Wire::String(r#"{"revision":0,"edits":[{"op":"put","node":{"id":1,"highlight":"ui.title","click":{"id":"late.scene.click","version":1,"arguments":"inspect"},"content":{"kind":"text","runs":[{"text":"NATIVE_SCENE_VERSION"}]}}},{"op":"root","id":1}]}"#.into())]).await?;
                host.call(buffer.id,"open",vec![Wire::Bool(false)]).await?;
                Ok(NativeEffect::read(Wire::Null))
            },
            "tokens"=>{
                let Wire::String(text)=args.remove(0)else{return Err("text".into())};
                Ok(NativeEffect::read(Wire::Unsigned(text.len()as u64)))
            },
            "generate"=>{
                let Wire::Host(observer)=args.remove(1)else{return Err("observer".into())};
                host.call(observer.id,"push",vec![Wire::String("{\"kind\":\"Text\",\"value\":\"NATIVE_MODEL_VERSION\"}".into())]).await?;
                host.call(observer.id,"push",vec![Wire::String("{\"kind\":\"Finished\"}".into())]).await?;
                Ok(NativeEffect::read(Wire::String("{\"Ok\":null}".into())))
            },
            "activate"|"activate_keys"=>{
                let keys=name=="activate_keys";
                let Wire::Host(desktop)=args.remove(0)else{return Err("desktop".into())};
                let Wire::Host(registry)=args.remove(0)else{return Err("registry".into())};
                let Wire::Host(buffer)=host.call(desktop.id,"attach",vec![Wire::String("late.native.panel".into()),Wire::String("LateNativePanel".into())]).await?else{return Err("buffer".into())};
                let revision=host.call(buffer.id,"revision",vec![]).await?;
                host.call(buffer.id,"update",vec![revision,Wire::String("NATIVE_PANEL_VERSION".into())]).await?;
                let handler=host.object(Contract{interface:id("ui",if keys{"action_handler"}else{"command_handler"}),types:BTreeMap::new(),methods:BTreeMap::from([("invoke".into(),method(vec![Shape::String],Shape::String))])},move|host,_,_|Box::pin(async move{
                    let revision=host.call(buffer.id,"revision",vec![]).await?;
                    host.call(buffer.id,"update",vec![revision,Wire::String("NATIVE_COMMAND_VERSION".into())]).await?;
                    Ok(NativeEffect::read(Wire::String("NativeCommandComplete".into())))
                }))?;
                if keys{
                    host.call(registry.id,"register",vec![Wire::String("{\"id\":\"late.native.probe\",\"description\":\"原生局部动作\",\"version\":1,\"parameters\":{\"kind\":\"Dynamic\"}}".into()),handler]).await?;
                    host.call(buffer.id,"keymap",vec![Wire::String("{\"version\":1,\"buffers\":[{\"buffer\":\"late.native.panel\",\"bindings\":[{\"keys\":[\"F2\"],\"action\":\"late.native.probe\"}]}]}".into())]).await?;
                    let Wire::Host(window)=host.call(buffer.id,"window",vec![Wire::Bool(false)]).await?else{return Err("window".into())};
                    host.call(window.id,"focus",vec![]).await?;
                }else{
                    host.call(registry.id,"register",vec![Wire::String("{\"name\":\"/native-probe\",\"usage\":\"\",\"description\":\"动态原生命令\"}".into()),handler]).await?;
                    host.call(buffer.id,"open",vec![Wire::Bool(false)]).await?;
                }
                Ok(NativeEffect::read(Wire::Null))
            },
            _=>Err("unknown".into())
        }
    }))
}
composition_native::export_module!(module);
