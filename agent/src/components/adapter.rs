//! 开放API type契约；Provider选择组件，不在宿主按协议名分支
use crate::*;
use composition_compat::{
    Contract, ExportObject, GuestContext, InterfaceId, LocalExecutor, Object,
    ObjectRef, TypedEffect, component_interface,
};
use std::{collections::BTreeMap, rc::Rc};
/// 内置 Chat Completions API type 名称
pub const OPENAI: &str = "openai-chat-completions";
/// 独立的无服务端会话 Responses API type
pub const RESPONSES: &str = "openai-responses";
/// Adapter 工厂的组件接口 major，与配置文件根 version 独立演进。
/// 默认选择和内置安装共用此值；自定义 Adapter 仍可显式选择其他 major。
pub const ADAPTER_PROTOCOL_MAJOR: u32 = 8;
/// 内置 Adapter 的唯一登记项，供运行时和离线目录共同使用。
/// 第三方工厂通过公开契约登记，无须加入此表。
pub struct BuiltinAdapter {
    /// 公开 API type 身份。
    pub name: &'static str,
    /// 内部组件协议 major。
    pub major: u32,
    /// 无副作用的能力与配置声明构造器。
    pub descriptor: fn() -> Descriptor,
}
/// 稳定顺序的内置工厂集合；查询不会安装组件或发起请求。
pub fn builtin_registry() -> &'static [BuiltinAdapter] {
    &[
        BuiltinAdapter {
            name: OPENAI,
            major: ADAPTER_PROTOCOL_MAJOR,
            descriptor: openai_descriptor,
        },
        BuiltinAdapter {
            name: RESPONSES,
            major: ADAPTER_PROTOCOL_MAJOR,
            descriptor: responses_descriptor,
        },
    ]
}
/// 根据开放 API type 和协议 major 返回工厂接口键
pub fn interface(name: &str, version: u32) -> String {
    contract(name, version).interface.key()
}
/// 为 name/version 绑定统一工厂 Shape，不按协议名分支生成不同业务行为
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
/// 返回 API 模型客户端的固定版本化契约
pub fn client_contract() -> Contract {
    ApiModelService::contract()
}
/// 同一模型实现的API客户端身份；不重新实现生成、计数或取消行为
pub struct ApiModelService {
    model: super::model::ModelService,
}
#[component_interface(namespace = "api", name = "model_client", version = 6)]
impl ApiModelService {
    /// 转交同一模型的结构化输入计数，不发起生成
    pub fn tokens(&self, input: TokenInput) -> composition_compat::Result<u64> {
        self.model.tokens(input)
    }
    /// 转交模型生成和观察者，保留业务 Result 及资源 undo 回执
    pub async fn generate(
        &self,
        context: GuestContext,
        input: ModelRequest,
        observer: ObjectRef<super::model::ModelObserver>,
    ) -> composition_compat::Result<TypedEffect<Result<()>>> {
        self.model.generate(context, input, observer).await
    }
}
/// 内置 Adapter 工厂，共享同 Provider 配置的连接池，不在 open 时生成回复
pub struct AdapterFactory {
    application: Application,
    attachments: crate::AttachmentStore,
    responses: bool,
    pools: Rc<std::cell::RefCell<BTreeMap<ConnectionKey, HttpModel>>>,
    executor: LocalExecutor,
}
/// 连接池键保留配置字段，不用序列化配置文本充当内部身份。
#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct ConnectionKey {
    name: String,
    endpoint: String,
    api_key_env: Option<String>,
    api_key: Option<crate::credentials::CredentialSource>,
    connect_ms: Option<u64>,
    response_headers_ms: Option<u64>,
    read_idle_ms: Option<u64>,
}
#[component_interface(
    namespace = "api",
    name = "adapter_template",
    version = 8
)]
impl AdapterFactory {
    /// 返回能力及严格参数 Schema，不进行网络访问
    pub fn describe(&self) -> composition_compat::Result<Descriptor> {
        Ok(self.descriptor())
    }
    /// 按 request 校验配置并在 caller 作用域导出客户端；错误保留内层业务类型
    ///
    /// 复用连接池但不复用调用授权，生成/计数/取消沿同一个 ModelService
    pub fn open(
        &self,
        caller: GuestContext,
        request: OpenRequest,
    ) -> composition_compat::Result<Result<ObjectRef<ApiModelService>>> {
        let model = match self.open_model(request) {
            Ok(model) => model,
            Err(error) => return Ok(Err(error)),
        };
        let service = Rc::new(ApiModelService {
            model: super::model::ModelService::new(model),
        });
        Ok(Ok(ObjectRef::new(service.export(&self.executor, caller)?)?))
    }
}
impl AdapterFactory {
    fn descriptor(&self) -> Descriptor {
        if self.responses {
            responses_descriptor()
        } else {
            openai_descriptor()
        }
    }
    fn open_model(&self, request: OpenRequest) -> Result<Rc<dyn Model>> {
        validate(&self.descriptor(), &request.provider)?;
        let cache =
            crate::PromptCacheConfig::from_options(&request.provider.options)?;
        cache.validate_responses(self.responses)?;
        let images = request
            .model
            .input_modalities
            .as_ref()
            .is_some_and(|input| input.iter().any(|kind| kind == "image"));
        let settings = HttpModelSettings {
            name: request.provider.name,
            endpoint: request.provider.endpoint,
            api_key_env: request.provider.api_key_env,
            api_key: request.provider.api_key,
            timeouts: request.provider.timeouts,
            model: String::new(),
        };
        let key = ConnectionKey {
            name: settings.name.clone(),
            endpoint: settings.endpoint.clone(),
            api_key_env: settings.api_key_env.clone(),
            api_key: settings.api_key.clone(),
            connect_ms: settings.timeouts.connect_ms,
            response_headers_ms: settings.timeouts.response_headers_ms,
            read_idle_ms: settings.timeouts.read_idle_ms,
        };
        let mut pools = self.pools.borrow_mut();
        let model = match pools.entry(key) {
            std::collections::btree_map::Entry::Occupied(entry) => {
                entry.get().clone()
            }
            std::collections::btree_map::Entry::Vacant(entry) => entry
                .insert(HttpModel::new(&settings)?.with_network_audit(
                    crate::network_audit::Client::new(self.application.clone()),
                ))
                .clone(),
        };
        let model = model
            .with_image_input(images)
            .with_attachment_store(self.attachments.clone());
        if self.responses {
            return Ok(Rc::new(ResponsesModel(model).configured(
                request.model.model,
                request.model.parameters,
                cache,
            )));
        }
        Ok(Rc::new(
            model
                .for_model(request.model.model, request.model.parameters)
                .with_prompt_cache(cache),
        ))
    }
}
/// Provider 装配时打开一个模型客户端的类型化输入
#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpenRequest {
    /// 已验证的连接策略和凭据引用
    pub provider: ProviderConfig,
    /// 模型身份、参数和预算声明
    pub model: ModelConfig,
}
/// Adapter 自描述值，宿主据此拒绝未知 options/parameters
#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Descriptor {
    /// 受支持输入、工具、计数与认证能力
    pub capabilities: Capabilities,
    /// 严格 Provider.options 对象 Schema
    pub options: serde_json::Value,
    /// 严格 Model.parameters 对象 Schema
    pub parameters: serde_json::Value,
}
/// Adapter 可观察能力；能力声明不替代宿主权限和预算
#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Capabilities {
    /// Adapter 可映射的推理等级；仍须与模型元数据取交集。
    #[serde(default)]
    pub thinking: Vec<magumu_knowledge::Thinking>,
    /// 支持的输入类型，当前必须包含 text
    pub input: Vec<String>,
    /// 是否支持工具调用
    pub tools: bool,
    /// token 计数的准确性声明
    pub token_count: TokenCounting,
    /// 支持的认证方案标签，如 bearer
    pub authentication: Vec<String>,
}
/// Adapter token 计数策略，不是供应商实际 usage
#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TokenCounting {
    /// 无精确 tokenizer 时使用保守估算
    Conservative,
    /// 使用与目标模型一致的精确计数
    Exact,
}
/// 返回内置 Chat Completions 能力和严格参数 Schema
pub fn openai_descriptor() -> Descriptor {
    Descriptor {
        capabilities: Capabilities {
            thinking: vec![
                magumu_knowledge::Thinking::Off,
                magumu_knowledge::Thinking::Minimal,
                magumu_knowledge::Thinking::Low,
                magumu_knowledge::Thinking::Medium,
                magumu_knowledge::Thinking::High,
            ],
            input: vec!["text".into(), "image".into()],
            tools: true,
            token_count: TokenCounting::Conservative,
            authentication: vec!["bearer".into()],
        },
        options: options_schema(false),
        parameters: openai_parameters_schema(),
    }
}
/// Responses 独立生成参数；连接策略沿用 Provider 所有权
pub fn responses_descriptor() -> Descriptor {
    let mut descriptor = openai_descriptor();
    descriptor.options = options_schema(true);
    descriptor.parameters = serde_json::json!({
        "description": "Responses独立生成参数；不允许覆盖连接或历史。",
        "type": "object",
        "properties": {
            "temperature": {"type": "number", "description": "采样温度。"},
            "top_p": {"type": "number", "description": "核采样概率。"},
            "reasoning": {
                "description": "供应商推理参数；能力由模型声明。",
                "type": "object",
                "properties": {
                    "effort": {"type": "string", "description": "推理强度。"},
                    "summary": {"type": "string", "description": "推理摘要策略。"}
                },
                "additionalProperties": false
            }
        },
        "additionalProperties": false
    });
    descriptor
}
/// 连接与认证由 Provider 字段承载，内置 Adapter 不接受额外连接选项。
fn options_schema(responses: bool) -> serde_json::Value {
    let mut cache = serde_json::to_value(
        schemars::generate::SchemaSettings::draft07()
            .into_generator()
            .into_root_schema_for::<crate::PromptCacheConfig>(),
    )
    .expect("Schema is JSON data");
    let definitions = cache
        .as_object_mut()
        .unwrap()
        .remove("definitions")
        .unwrap_or_else(|| serde_json::json!({}));
    cache.as_object_mut().unwrap().remove("$schema");
    if !responses {
        // 协议专属选项在目录Schema层即拒绝，和open时的语义校验一致。
        cache["properties"]
            .as_object_mut()
            .unwrap()
            .remove("responses");
    }
    serde_json::json!({
        "description":"OpenAI协议连接选项；地址、凭据和超时由Provider公共字段控制。",
        "type": "object",
        "definitions":definitions,
        "properties": {
            "prompt_cache": cache
        },
        "additionalProperties": false,
    })
}
/// 仅声明可以透传的生成参数，模型名、消息和输出限制由宿主管理。
fn openai_parameters_schema() -> serde_json::Value {
    serde_json::json!({
        "description":"模型生成参数，随下一请求生效；具体数值可用范围仍受所选供应商和模型约束。",
        "type": "object",
        "properties": {
            "temperature": { "type": "number", "description":"采样温度；省略时使用服务端默认值。" },
            "top_p": { "type": "number", "description":"核采样概率；省略时使用服务端默认值。" },
            "frequency_penalty": { "type": "number", "description":"按词频施加的重复惩罚；省略时不额外指定。" },
            "presence_penalty": { "type": "number", "description":"按已出现词施加的重复惩罚；省略时不额外指定。" },
            "seed": { "type": "integer", "description":"供应商支持时使用的采样种子，不保证跨模型确定性。" },
            "stop": {
                "description":"遇到任一停止字符串时结束生成；省略时使用模型默认策略。",
                "type": "array",
                "items": { "type": "string", "description":"停止字符串，按供应商原协议传递。" },
            },
        },
        "additionalProperties": false,
    })
}
/// 按 descriptor 校验 provider 的认证、options 和各模型 parameters
///
/// 不发请求；无能力或未知参数为 Configuration/参数校验错误
pub fn validate(
    descriptor: &Descriptor,
    provider: &ProviderConfig,
) -> Result<()> {
    descriptor.validate()?;
    if matches!(provider.adapter.as_str(), OPENAI | RESPONSES) {
        let url = reqwest::Url::parse(&provider.endpoint)
            .map_err(|_| Error::Configuration("invalid model URL".into()))?;
        if !matches!(url.scheme(), "http" | "https")
            || url.query().is_some()
            || url.fragment().is_some()
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return Err(Error::Configuration("invalid model URL".into()));
        }
    }
    if (provider.api_key_env.is_some() || provider.api_key.is_some())
        && descriptor.capabilities.authentication.is_empty()
    {
        return Err(Error::Configuration("Adapter未声明凭据接入能力".into()));
    }
    configuration_schema("adapter.options", &descriptor.options)?
        .validate(&provider.options)
        .map_err(configuration_error)?;
    if matches!(provider.adapter.as_str(), OPENAI | RESPONSES) {
        crate::PromptCacheConfig::from_options(&provider.options)?
            .validate_responses(provider.adapter == RESPONSES)?;
    }
    let parameters =
        configuration_schema("adapter.parameters", &descriptor.parameters)?;
    for model in &provider.models {
        parameters
            .validate(&model.parameters)
            .map_err(configuration_error)?;
    }
    Ok(())
}
impl Descriptor {
    /// 校验文本能力、认证标签及拒绝未知字段的受支持 Schema
    pub fn validate(&self) -> Result<()> {
        if !self.capabilities.input.iter().any(|kind| kind == "text")
            || self.capabilities.authentication.iter().any(|scheme| {
                scheme.is_empty()
                    || scheme.len() > 64
                    || scheme.chars().any(char::is_control)
            })
        {
            return Err(Error::Configuration(
                "Adapter能力描述无效或不支持文本消息".into(),
            ));
        }
        if [&self.options, &self.parameters].iter().any(|schema| {
            schema["type"] != "object"
                || schema["additionalProperties"] != false
        }) {
            return Err(Error::Configuration(
                "Adapter选项和参数Schema须为拒绝未知字段的object".into(),
            ));
        }
        configuration_schema("adapter.options", &self.options)?;
        configuration_schema("adapter.parameters", &self.parameters)?;
        Ok(())
    }
}
fn configuration_schema(
    id: &str,
    schema: &serde_json::Value,
) -> Result<composition_config::CompiledDefinition> {
    composition_config::Definition::new(id, schema.clone())
        .and_then(|definition| definition.compile())
        .map_err(configuration_error)
}
fn configuration_error(error: composition_config::Error) -> Error {
    Error::Configuration(error.to_string())
}
/// 在 application 安装内置工厂并登记客户端/观察者契约，不启动生成
///
/// 装配失败为 Protocol，所有资源归该应用所有权树
pub async fn install_builtin(application: &Application) -> Result<()> {
    install_builtin_with_attachments(
        application,
        crate::AttachmentStore::user()?,
    )
    .await
}
/// 注入宿主管理的附件根；不使用进程环境作为测试图片的隔离边界
pub async fn install_builtin_with_attachments(
    application: &Application,
    attachments: crate::AttachmentStore,
) -> Result<()> {
    crate::network_audit::ensure(application).await?;
    application
        .interfaces()
        .declare_contract(client_contract())
        .map_err(|error| Error::Protocol(error.to_string()))?;
    application
        .interfaces()
        .declare_contract(super::model::observer_contract())
        .map_err(|error| Error::Protocol(error.to_string()))?;
    // 每个API各有独立core owner，可单独诊断与退役，不捆绑两种协议
    for builtin in builtin_registry() {
        application
            .install::<BuiltinAdapterAssembly>(BuiltinAdapterAssemblyInputs {
                application: application.clone(),
                name: builtin.name.into(),
                attachments: attachments.clone(),
            })
            .await
            .map_err(|error| Error::Protocol(error.to_string()))?;
    }
    Ok(())
}
#[derive(composition_host::Component)]
#[component(
    contracts = vec![
        contract(&inputs.name, ADAPTER_PROTOCOL_MAJOR),
        crate::discovery::protocol::contract(&inputs.name),
    ],
    exports = export_builtin_adapter
)]
struct BuiltinAdapterAssembly {
    #[input]
    application: Application,
    #[input]
    name: String,
    #[input]
    attachments: crate::AttachmentStore,
}
fn export_builtin_adapter(
    instance: Rc<BuiltinAdapterAssembly>,
    owner: GuestContext,
    executor: composition_compat::LocalExecutor,
) -> composition_compat::Result<Vec<Object>> {
    let adapter = Rc::new(AdapterFactory {
        application: instance.application.clone(),
        attachments: instance.attachments.clone(),
        responses: instance.name == RESPONSES,
        pools: Rc::new(std::cell::RefCell::new(BTreeMap::new())),
        executor: executor.clone(),
    });
    let factory = adapter.export_owned(
        &executor,
        owner.core_owner(),
        contract(&instance.name, ADAPTER_PROTOCOL_MAJOR).interface,
    )?;
    let discovery = crate::discovery::protocol::export_openai(
        &instance.name,
        &executor,
        owner,
        crate::network_audit::Client::new(instance.application.clone()),
    )?;
    Ok(vec![factory, discovery])
}
pub(crate) async fn describe(
    context: &GuestContext,
    object: &Object,
) -> Result<Descriptor> {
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
    Ok(value)
}
#[cfg(test)]
mod tests {
    use super::*;
    use composition_compat::{Method, Shape};
    #[test]
    fn generated_factory_and_api_client_reject_previous_wire_contracts() {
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
        assert_ne!(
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
        assert_ne!(
            client_contract().fingerprint().unwrap(),
            client.fingerprint().unwrap()
        );
    }
}
