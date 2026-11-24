//! 运行中宿主之后才编译；通过公开DTO和稳定ABI注册未知展示实现
use composition_compat::{Contract, ExportObject, InterfaceId, Method, Shape};
use composition_native::{Wire, sdk::{Module, NativeEffect}, typed::NativeValue};
use next_tool_presenter::{document::Document, Mode, Registration, Request, ToolPresenter};
use std::collections::BTreeMap;
fn module() -> Module {
    let descriptor = Contract {
        interface: InterfaceId { namespace: "late".into(), name: "presenter".into(), major: 1 },
        types: BTreeMap::new(),
        methods: BTreeMap::from([("activate".into(), Method {
            arguments: vec![Shape::Object(InterfaceId {
                namespace: "ui".into(), name: "tool_presenters".into(), major: 2,
            }), Shape::Dynamic],
            output: Shape::Null,
        })]),
    };
    Module::new(descriptor, |host, _, mut args| Box::pin(async move {
        let Wire::Host(registry) = args.remove(0) else {
            return Err("registry capability required".into());
        };
        let binding = args.remove(0);
        let handler = host.object(ToolPresenter::contract(), |_, _, mut args| Box::pin(async move {
            let request = Request::from_wire(args.remove(0))?;
            request.validate().map_err(|error| error.to_string())?;
            let label = match request.mode {
                Mode::Compact => "NATIVE_DISPLAY_VERSION",
                Mode::Detail => "NATIVE_DISPLAY_VERSION DETAIL",
            };
            Ok(NativeEffect::read(Document::text(label).into_wire()?))
        }))?;
        let registration = Registration { tool: TOOL_NAME.into(), generation: TOOL_GENERATION };
        host.call(registry.id, "register", vec![registration.into_wire()?, binding, handler]).await?;
        Ok(NativeEffect::read(Wire::Null))
    }))
}
composition_native::export_module!(module);
