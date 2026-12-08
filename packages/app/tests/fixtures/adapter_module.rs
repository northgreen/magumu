//! 未知API type实现由已运行宿主发现；固定请求与结果直接使用公开DTO
use composition_native::{
    Wire,
    sdk::{Module, NativeEffect},
    typed::NativeValue,
};
use magumu_run_controller::{
    ModelEvent, ModelRequest, TokenInput, components::adapter,
};

fn success(value: Wire) -> Wire {
    Wire::Variant {
        type_name: "Result".into(),
        case: "ok".into(),
        value: Box::new(value),
    }
}
fn descriptor() -> adapter::Descriptor {
    adapter::Descriptor {
        capabilities: adapter::Capabilities {
            thinking: vec![],
            input: vec!["text".into()],
            tools: true,
            token_count: adapter::TokenCounting::Conservative,
            authentication: vec![],
        },
        options: serde_json::json!({
            "description":"测试Adapter不接受连接选项。",
            "type":"object","additionalProperties":false
        }),
        parameters: serde_json::json!({
            "description":"测试模型生成参数。",
            "type":"object", "properties":{"temperature":{
                "description":"采样温度，直接传给测试模型。", "type":"number"
            }},
            "additionalProperties":false,
        }),
    }
}
fn module() -> Module {
    Module::new(
        adapter::contract("late-native", adapter::ADAPTER_PROTOCOL_MAJOR),
        |host, name, mut args| {
            Box::pin(async move {
                if name == "describe" {
                    return Ok(NativeEffect::read(descriptor().into_wire()?));
                }
                let request = adapter::OpenRequest::from_wire(args.remove(0))?;
                let remote = request.model.model;
                let object =
                    host.object(adapter::client_contract(), move |host, name, mut args| {
                        let remote = remote.clone();
                        Box::pin(async move {
                            if name == "tokens" {
                                let input = TokenInput::from_wire(args.remove(0))?;
                                let size = match input {
                                    TokenInput::Text(text) => text.len(),
                                    _ => 1024,
                                };
                                return Ok(NativeEffect::read(Wire::Unsigned(size as u64)));
                            }
                            let request = ModelRequest::from_wire(args.remove(0))?;
                            if request.output_limit != Some(1024) {
                                return Err("model output limit not applied".into());
                            }
                            let Wire::Host(observer) = args.remove(0) else {
                                return Err("observer capability required".into());
                            };
                            for event in [
                                ModelEvent::Text(format!("NATIVE_MODEL_VERSION:{remote}")),
                                ModelEvent::Finished,
                            ] {
                                let reply = host
                                    .call(observer.id, "push", vec![event.into_wire()?])
                                    .await?;
                                Result::<(), magumu_run_controller::Error>::from_wire(reply)?
                                    .map_err(|error| error.to_string())?;
                            }
                            Ok(NativeEffect::read(
                                Ok::<(), magumu_run_controller::Error>(()).into_wire()?,
                            ))
                        })
                    })?;
                Ok(NativeEffect::read(success(object)))
            })
        },
    )
}
composition_native::export_module!(module);
