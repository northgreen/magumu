//! 由固定宿主启动后才编译的未知 Adapter 可选发现组件。
use composition_native::{
    Wire,
    sdk::{Host, Module, NativeEffect, NativeFuture},
    typed::NativeValue,
};
use magumu_run_controller::discovery::{
    Candidate, Candidates,
    protocol::{self, Description, Request},
};

/// 根工厂只装配方法处理器，不执行发现。
fn module() -> Module {
    Module::new(protocol::contract("late-discovery"), invoke)
}
fn invoke(
    _host: Host,
    method: String,
    args: Vec<Wire>,
) -> NativeFuture<NativeEffect> {
    Box::pin(async move { dispatch(&method, args) })
}
fn dispatch(method: &str, mut args: Vec<Wire>) -> Result<NativeEffect, String> {
    if method == "describe" {
        return Ok(NativeEffect::read(
            Description {
                authentication: "none".into(),
                pagination: "none".into(),
            }
            .into_wire()?,
        ));
    }
    let request = Request::from_wire(args.remove(0))?;
    request
        .settings
        .validate()
        .map_err(|_| "invalid discovery settings")?;
    let Wire::Host(_) = args.remove(0) else {
        return Err("cancellation capability required".into());
    };
    let result = Ok::<_, magumu_run_controller::Error>(Candidates {
        models: vec![Candidate {
            id: "unknown-adapter/candidate".into(),
        }],
        pages: 1,
    });
    Ok(NativeEffect::read(result.into_wire()?))
}
composition_native::export_module!(module);
