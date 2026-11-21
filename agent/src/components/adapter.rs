//! 开放API type契约；Provider选择组件，不在宿主按协议名分支
use crate::*;
use composition_compat::{
    Contract, ExportObject, GuestContext, InterfaceId, LocalExecutor, Object, ObjectRef,
    TypedEffect, component_interface,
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
    AdapterFactory::contract_at(InterfaceId {
        namespace: "api".into(),
        name,
        major: version,
    })
}
pub fn client_contract() -> Contract {
    ApiModelService::contract()
}
/// 同一模型实现的API客户端身份；不重新实现生成、计数或取消行为
pub struct ApiModelService {
    model: super::model::ModelService,
}
#[component_interface(namespace = "api", name = "model_client", version = 1)]
impl ApiModelService {
    pub fn tokens(&self, input: String) -> composition_compat::Result<u64> {
        self.model.tokens(input)
    }
    pub async fn generate(
        &self,
        context: GuestContext,
        input: String,
        observer: ObjectRef<super::model::ModelObserver>,
    ) -> composition_compat::Result<TypedEffect<String>> {
        self.model.generate(context, input, observer).await
    }
}
pub struct AdapterFactory {
    pools: Rc<std::cell::RefCell<BTreeMap<String, HttpModel>>>,
    executor: LocalExecutor,
}
#[component_interface(namespace = "api", name = "adapter_template", version = 1)]
impl AdapterFactory {
    pub fn describe(&self) -> composition_compat::Result<String> {
        serde_json::to_string(&openai_descriptor()).map_err(foreign)
    }
    pub fn open(
        &self,
        caller: GuestContext,
        input: String,
    ) -> composition_compat::Result<ObjectRef<ApiModelService>> {
        let request: OpenRequest = serde_json::from_str(&input).map_err(foreign)?;
        validate(&openai_descriptor(), &request.provider).map_err(foreign)?;
        let settings = HttpModelSettings {
            name: request.provider.name,
            endpoint: request.provider.endpoint,
            api_key_env: request.provider.api_key_env,
            timeouts: request.provider.timeouts,
            model: String::new(),
        };
        let key = serde_json::to_string(&settings).map_err(foreign)?;
        if !self.pools.borrow().contains_key(&key) {
            let model = HttpModel::new(&settings).map_err(foreign)?;
            self.pools.borrow_mut().insert(key.clone(), model);
        }
        let model = self.pools.borrow()[&key]
            .clone()
            .for_model(request.model.model, request.model.parameters);
        let service = Rc::new(ApiModelService {
            model: super::model::ModelService::new(Rc::new(model)),
        });
        ObjectRef::new(service.export(&self.executor, caller)?)
    }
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
    application
        .install::<BuiltinAdapterAssembly>(BuiltinAdapterAssemblyInputs {})
        .await
        .map_err(|error| Error::Protocol(error.to_string()))?;
    Ok(())
}
#[derive(composition_host::Component)]
#[component(contracts=vec![contract(OPENAI,1)],exports=export_builtin_adapter)]
struct BuiltinAdapterAssembly {}
fn export_builtin_adapter(
    _instance: Rc<BuiltinAdapterAssembly>,
    owner: GuestContext,
    executor: composition_compat::LocalExecutor,
) -> composition_compat::Result<Vec<Object>> {
    let adapter = Rc::new(AdapterFactory {
        pools: Rc::new(std::cell::RefCell::new(BTreeMap::new())),
        executor: executor.clone(),
    });
    Ok(vec![adapter.export_owned(
        &executor,
        owner.core_owner(),
        contract(OPENAI, 1).interface,
    )?])
}
pub(crate) async fn describe(context: &GuestContext, object: &Object) -> Result<Descriptor> {
    let client = AdapterFactoryClient::new_at(
        object.clone(),
        context.clone(),
        object.contract().interface.clone(),
    )
    .map_err(|error| Error::Protocol(error.to_string()))?;
    let value = client
        .describe()
        .await
        .map_err(|error| Error::Protocol(error.to_string()))?;
    Ok(serde_json::from_str(&value)?)
}
#[cfg(test)]
mod tests {
    use super::*;
    use composition_compat::{Method, Shape};
    #[test]
    fn generated_factory_and_api_client_keep_previous_wire_contracts() {
        let client_id = InterfaceId {
            namespace: "api".into(),
            name: "model_client".into(),
            major: 1,
        };
        let previous = Contract {
            interface: InterfaceId {
                namespace: "api".into(),
                name: "adapter_6563686f".into(),
                major: 2,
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
                        output: Shape::Object(client_id.clone()),
                    },
                ),
            ]),
        };
        assert_eq!(
            contract("echo", 2).fingerprint().unwrap(),
            previous.fingerprint().unwrap()
        );
        let client = Contract {
            interface: client_id,
            types: BTreeMap::new(),
            methods: BTreeMap::from([
                (
                    "tokens".into(),
                    Method {
                        arguments: vec![Shape::String],
                        output: Shape::Integer {
                            signed: false,
                            bits: 64,
                        },
                    },
                ),
                (
                    "generate".into(),
                    Method {
                        arguments: vec![
                            Shape::String,
                            Shape::Object(InterfaceId {
                                namespace: "agent".into(),
                                name: "model_observer".into(),
                                major: 1,
                            }),
                        ],
                        output: Shape::String,
                    },
                ),
            ]),
        };
        assert_eq!(
            client_contract().fingerprint().unwrap(),
            client.fingerprint().unwrap()
        );
    }
}
