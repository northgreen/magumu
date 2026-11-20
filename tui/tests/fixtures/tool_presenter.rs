//! 运行中的宿主之后才编译；精确绑定由装配者注入，模块只依赖稳定跨语言协议
use composition_compat::{Contract, InterfaceId, Method, Shape};
use composition_native::{Wire, sdk::{Module, NativeEffect}};
use std::collections::BTreeMap;
fn id(name: &str) -> InterfaceId {
    InterfaceId { namespace: "ui".into(), name: name.into(), major: 1 }
}
fn module() -> Module {
    let descriptor = Contract {
        interface: InterfaceId { namespace: "late".into(), name: "presenter".into(), major: 1 },
        types: BTreeMap::new(),
        methods: BTreeMap::from([("activate".into(), Method {
            arguments: vec![Shape::Object(id("tool_presenters")), Shape::Dynamic], output: Shape::Null,
        })]),
    };
    Module::new(descriptor, |host, _, mut args| Box::pin(async move {
        let Wire::Host(registry) = args.remove(0) else { return Err("registry capability required".into()) };
        let binding = args.remove(0);
        let handler = host.object(Contract {
            interface: id("tool_presenter"), types: BTreeMap::new(),
            methods: BTreeMap::from([("project".into(), Method { arguments: vec![Shape::String], output: Shape::String })]),
        }, |_, _, args| Box::pin(async move {
            let Some(Wire::String(input)) = args.first() else { return Err("request JSON required".into()) };
            let request: serde_json::Value = serde_json::from_str(input).map_err(|error|error.to_string())?;
            if request["version"] != 1 { return Err("unsupported presentation version".into()) }
            let label = match request["mode"].as_str() {
                Some("compact") => "NATIVE_DISPLAY_VERSION".to_owned(),
                Some("detail") => "NATIVE_DISPLAY_VERSION DETAIL".to_owned(),
                _ => return Err("unknown presentation mode".into()),
            };
            let document = serde_json::json!({"lines":[{"spans":[{"text":label,"style":{"foreground":"#76d7b4"}}]}]});
            Ok(NativeEffect::read(Wire::String(document.to_string())))
        }))?;
        host.call(registry.id, "register", vec![Wire::String(r#"REGISTRATION_JSON"#.into()), binding, handler]).await?;
        Ok(NativeEffect::read(Wire::Null))
    }))
}
composition_native::export_module!(module);
