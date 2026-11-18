//! 开放API type契约；Provider选择组件，不在宿主按协议名分支
use crate::*;
use composition_compat::{
    Contract, Effect, GuestContext, InterfaceId, Method, Object, Shape, Value as Wire,
};
use std::{collections::BTreeMap, rc::Rc};
pub const OPENAI: &str = "openai-chat-completions";
pub fn interface(name: &str, version: u32) -> String {
    contract(name, version).interface.key()
}
pub fn contract(name: &str, version: u32) -> Contract {
    let name = format!(
        "adapter_{}",
        name.as_bytes()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    );
    Contract {
        interface: InterfaceId {
            namespace: "api".into(),
            name,
            major: version,
        },
        types: BTreeMap::new(),
        methods: BTreeMap::from([
            (
                "describe".into(),
                Method {
                    arguments: vec![],
                    output: Shape::String,
                },
            ),
            (
                "open".into(),
                Method {
                    arguments: vec![Shape::String],
                    output: Shape::Object(client_contract().interface),
                },
            ),
        ]),
    }
}
pub fn client_contract() -> Contract {
    let mut contract = super::model::contract("adapter-client");
    contract.interface = InterfaceId {
        namespace: "api".into(),
        name: "model_client".into(),
        major: 1,
    };
    contract
}
#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpenRequest {
    pub provider: ProviderConfig,
    pub model: ModelConfig,
}
#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Descriptor {
    pub capabilities: Capabilities,
    pub options: serde_json::Value,
    pub parameters: serde_json::Value,
}
#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Capabilities {
    pub input: Vec<String>,
    pub tools: bool,
    pub token_count: TokenCounting,
    pub authentication: Vec<String>,
}
#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TokenCounting {
    Conservative,
    Exact,
}
fn foreign(error: impl std::fmt::Display) -> composition_compat::Error {
    composition_compat::Error::InvalidOperation(error.to_string())
}
pub fn openai_descriptor() -> Descriptor {
    Descriptor {
        capabilities: Capabilities {
            input: vec!["text".into()],
            tools: true,
            token_count: TokenCounting::Conservative,
            authentication: vec!["bearer".into()],
        },
        options: serde_json::json!({"type":"object","properties":{},"additionalProperties":false}),
        parameters: serde_json::json!({"type":"object","properties":{"temperature":{"type":"number"},"top_p":{"type":"number"},"frequency_penalty":{"type":"number"},"presence_penalty":{"type":"number"},"seed":{"type":"integer"},"stop":{"type":"array","items":{"type":"string"}}},"additionalProperties":false}),
    }
}
pub fn validate(descriptor: &Descriptor, provider: &ProviderConfig) -> Result<()> {
    descriptor.validate()?;
    if provider.api_key_env.is_some() && descriptor.capabilities.authentication.is_empty() {
        return Err(Error::Configuration("Adapter未声明凭据接入能力".into()));
    }
    crate::schema::validate(&descriptor.options, &provider.options)?;
    for model in &provider.models {
        crate::schema::validate(&descriptor.parameters, &model.parameters)?;
    }
    Ok(())
}
impl Descriptor {
    pub fn validate(&self) -> Result<()> {
        if !self.capabilities.input.iter().any(|kind| kind == "text")
            || self.capabilities.authentication.iter().any(|scheme| {
                scheme.is_empty() || scheme.len() > 64 || scheme.chars().any(char::is_control)
            })
        {
            return Err(Error::Configuration(
                "Adapter能力描述无效或不支持文本消息".into(),
            ));
        }
        if [&self.options, &self.parameters]
            .iter()
            .any(|schema| schema["type"] != "object" || schema["additionalProperties"] != false)
        {
            return Err(Error::Configuration(
                "Adapter选项和参数Schema须为拒绝未知字段的object".into(),
            ));
        }
        crate::schema::check_schema(&self.options)?;
        crate::schema::check_schema(&self.parameters)?;
        Ok(())
    }
}
pub async fn install_builtin(application: &Application) -> Result<()> {
    application
        .interfaces()
        .declare_contract(client_contract())
        .map_err(|error| Error::Protocol(error.to_string()))?;
    application
        .interfaces()
        .declare_contract(super::model::observer_contract())
        .map_err(|error| Error::Protocol(error.to_string()))?;
    let descriptor = contract(OPENAI, 1);
    application
        .provide(descriptor.clone(), move |owner, executor| {
            let descriptor = descriptor.clone();
            Box::pin(async move {
                // 相同Provider设置的模型克隆同一reqwest客户端，共享连接池；缓存随Adapter代次回收
                let pools = Rc::new(std::cell::RefCell::new(BTreeMap::<String, HttpModel>::new()));
                let local = executor.clone();
                Object::export(
                    &executor,
                    owner,
                    descriptor,
                    move |caller, method, mut args| {
                        let executor = local.clone();
                        let pools = pools.clone();
                        Box::pin(async move {
                            if method == "describe" {
                                return Ok(Effect::read(Wire::String(
                                    serde_json::to_string(&openai_descriptor()).map_err(foreign)?,
                                )));
                            }
                            let Wire::String(input) = args.remove(0) else {
                                unreachable!()
                            };
                            let request: OpenRequest =
                                serde_json::from_str(&input).map_err(foreign)?;
                            validate(&openai_descriptor(), &request.provider).map_err(foreign)?;
                            let settings = HttpModelSettings {
                                name: request.provider.name,
                                endpoint: request.provider.endpoint,
                                api_key_env: request.provider.api_key_env,
                                timeouts: request.provider.timeouts,
                                model: String::new(),
                            };
                            let key = serde_json::to_string(&settings).map_err(foreign)?;
                            if !pools.borrow().contains_key(&key) {
                                let model = HttpModel::new(&settings).map_err(foreign)?;
                                pools.borrow_mut().insert(key.clone(), model);
                            }
                            let model = pools.borrow()[&key]
                                .clone()
                                .for_model(request.model.model, request.model.parameters);
                            let object = super::model::export(
                                &executor,
                                caller,
                                client_contract(),
                                Rc::new(model),
                            )?;
                            Ok(Effect::read(Wire::Object(object)))
                        })
                    },
                )
            })
        })
        .await
        .map_err(|error| Error::Protocol(error.to_string()))?;
    Ok(())
}
pub(crate) async fn describe(context: &GuestContext, object: &Object) -> Result<Descriptor> {
    let Wire::String(value) = object
        .invoke(context, "describe", vec![])
        .await
        .map_err(|error| Error::Protocol(error.to_string()))?
    else {
        return Err(Error::Protocol("Adapter描述类型错误".into()));
    };
    Ok(serde_json::from_str(&value)?)
}
