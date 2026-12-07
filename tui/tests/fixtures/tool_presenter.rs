//! 运行中宿主之后才编译；通过公开DTO和稳定ABI注册未知展示实现
use composition_compat::{Contract, ExportObject, InterfaceId, Method, Shape};
use composition_native::{
    Wire,
    sdk::{Host, Module, NativeEffect},
    typed::NativeValue,
};
use magumu_tool_presenter::document::Document;
use magumu_tui::components::tool_presenters::{
    Mode, Registration, Request, ToolPresenter,
};
use std::collections::BTreeMap;

fn descriptor() -> Contract {
    let registry = InterfaceId {
        namespace: "ui".into(),
        name: "tool_presenters".into(),
        major: 2,
    };
    let activate = Method {
        arguments: vec![Shape::Object(registry), Shape::Dynamic],
        output: Shape::Null,
    };
    Contract {
        interface: InterfaceId {
            namespace: "late".into(),
            name: "presenter".into(),
            major: 1,
        },
        types: BTreeMap::new(),
        methods: BTreeMap::from([("activate".into(), activate)]),
    }
}

async fn present(mut args: Vec<Wire>) -> Result<NativeEffect, String> {
    let request = Request::from_wire(args.remove(0))?;
    request.validate().map_err(|error| error.to_string())?;
    let label = match request.mode {
        Mode::Compact => "NATIVE_DISPLAY_VERSION",
        Mode::Detail => "NATIVE_DISPLAY_VERSION DETAIL",
    };
    Ok(NativeEffect::read(Document::text(label).into_wire()?))
}

async fn activate(
    host: Host,
    mut args: Vec<Wire>,
) -> Result<NativeEffect, String> {
    let Wire::Host(registry) = args.remove(0) else {
        return Err("registry capability required".into());
    };
    let binding = args.remove(0);
    let handler = host.object(ToolPresenter::contract(), |_, _, args| {
        Box::pin(present(args))
    })?;
    let registration = Registration {
        tool: TOOL_NAME.into(),
        generation: TOOL_GENERATION,
    };
    host.call(
        registry.id,
        "register",
        vec![registration.into_wire()?, binding, handler],
    )
    .await?;
    Ok(NativeEffect::read(Wire::Null))
}

fn module() -> Module {
    Module::new(descriptor(), |host, _, args| Box::pin(activate(host, args)))
}
composition_native::export_module!(module);
