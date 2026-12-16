//! 开放API type契约；Provider选择组件，不在宿主按协议名分支
use crate::model_bridge::factory_cache::{CacheKey, FactoryCache};
pub use crate::model_bridge::factory_cache::{
    FACTORY_CACHE_BYTES, FACTORY_CACHE_CAPACITY,
};
use crate::model_bridge::factory_pool::{Factories, FactoryPool};
use crate::*;
use composition_compat::portable::ServiceRef;
use composition_compat::{
    Contract, ExportObject, GuestContext, InterfaceId, LocalExecutor, Object,
    ObjectRef, TypedEffect, component_interface,
};
use magumu_agent::model::Request;
use magumu_model::service::CountPageSource;
use std::rc::Rc;
/// 内置 Chat Completions API type 名称
pub const OPENAI: &str = "openai-chat-completions";
/// 独立的无服务端会话 Responses API type
pub const RESPONSES: &str = "openai-responses";
/// Adapter 工厂的组件接口 major，与配置文件根 version 独立演进。
/// 默认选择和内置安装共用此值；自定义 Adapter 仍可显式选择其他 major。
pub const ADAPTER_PROTOCOL_MAJOR: u32 = 8;
#[cfg(test)]
#[path = "../model_bridge/worker_tests.rs"]
mod worker_tests;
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
    model: Rc<crate::model_bridge::service::Backend>,
}
#[component_interface(namespace = "api", name = "model_client", version = 6)]
impl ApiModelService {
    /// 转交同一模型的结构化输入计数，不发起生成
    pub async fn tokens(
        &self,
        context: GuestContext,
        input: TokenInput,
    ) -> composition_compat::Result<u64> {
        self.model.tokens(context, input).await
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
/// The paged peer returns both clients from one adapter open.
pub(crate) struct PagedAdapterFactory(Rc<AdapterFactory>);

pub(crate) fn paged_factory_contract(name: &str, major: u32) -> Contract {
    let mut identity = contract(name, major).interface;
    identity.name.push_str("_paged");
    PagedAdapterFactory::contract_at(identity)
}

pub(crate) fn paired_factories(
    model: &AdapterFactoryClient,
    paged: &PagedAdapterFactoryClient,
) -> bool {
    model.object.shares_origin(&paged.object)
}

#[component_interface(
    namespace = "api",
    name = "adapter_paged_template",
    version = 8
)]
impl PagedAdapterFactory {
    pub async fn open(
        &self,
        caller: GuestContext,
        request: OpenRequest,
    ) -> composition_compat::Result<
        Result<(ObjectRef<ApiModelService>, ObjectRef<ApiPagedModel>)>,
    > {
        let factory = &self.0;
        let model = match factory.open_model(caller.clone(), request).await? {
            Ok(model) => Rc::new(model),
            Err(error) => return Ok(Err(error)),
        };
        let primary = Rc::new(ApiModelService {
            model: model.clone(),
        })
        .export(&factory.executor, caller.clone())?;
        let paged =
            Rc::new(ApiPagedModel(model)).export(&factory.executor, caller)?;
        Ok(Ok((ObjectRef::new(primary)?, ObjectRef::new(paged)?)))
    }
}

pub(crate) struct ApiPagedModel(Rc<crate::model_bridge::service::Backend>);

#[component_interface(
    namespace = "api",
    name = "model_paged_count",
    version = 1
)]
impl ApiPagedModel {
    pub async fn count(
        &self,
        caller: GuestContext,
        header: Request,
        source: ServiceRef<CountPageSource>,
    ) -> composition_compat::Result<Result<Option<u64>>> {
        use crate::model_bridge::paged_count::PagedCountOutcome;
        Ok(self
            .0
            .count_paged(caller, header, source)
            .await
            .map(|outcome| match outcome {
                PagedCountOutcome::Unsupported => None,
                PagedCountOutcome::Counted(count) => Some(count),
            }))
    }
}

/// 内置 Adapter 工厂，共享同 Provider 配置的连接池，不在 open 时生成回复
pub struct AdapterFactory {
    application: Application,
    attachments: crate::AttachmentStore,
    responses: bool,
    pools: Rc<std::cell::RefCell<FactoryCache<ConnectionKey, Rc<FactoryPool>>>>,
    executor: LocalExecutor,
    owner: GuestContext,
}
/// 连接池键保留配置字段，不用序列化配置文本充当内部身份。
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
struct ConnectionKey {
    name: String,
    endpoint: String,
    api_key_env: Option<String>,
    api_key: Option<crate::credentials::CredentialSource>,
    connect_ms: Option<u64>,
    response_headers_ms: Option<u64>,
    read_idle_ms: Option<u64>,
    options: String,
}
impl CacheKey for ConnectionKey {
    fn owned_bytes(&self) -> usize {
        let credentials = match &self.api_key {
            Some(crate::credentials::CredentialSource::Literal(value)) => {
                value.capacity()
            }
            Some(crate::credentials::CredentialSource::Command(command)) => {
                command.argv.capacity() * std::mem::size_of::<String>()
                    + command.argv.iter().map(String::capacity).sum::<usize>()
            }
            None => 0,
        };
        std::mem::size_of::<Self>()
            + self.name.capacity()
            + self.endpoint.capacity()
            + self.api_key_env.as_ref().map_or(0, String::capacity)
            + self.options.capacity()
            + credentials
    }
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
    pub async fn open(
        &self,
        caller: GuestContext,
        request: OpenRequest,
    ) -> composition_compat::Result<Result<ObjectRef<ApiModelService>>> {
        let model = match self.open_model(caller.clone(), request).await? {
            Ok(model) => model,
            Err(error) => return Ok(Err(error)),
        };
        let service = Rc::new(ApiModelService {
            model: Rc::new(model),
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
    async fn open_model(
        &self,
        caller: GuestContext,
        request: OpenRequest,
    ) -> composition_compat::Result<Result<crate::model_bridge::service::Backend>>
    {
        let key = match self.connection_key(&request) {
            Ok(key) => key,
            Err(error) => return Ok(Err(error)),
        };
        let context = composition_compat::portable::CallContext::local(
            caller,
            self.owner.clone(),
            self.executor.clone(),
        );
        // 预算在构造前受理；逐出仅移除缓存引用，活动Backend继续保活。
        let pool = self.pools.borrow_mut().get_or_insert(key, || {
            Rc::new(FactoryPool::new(
                self.application.clone(),
                self.owner.clone(),
                self.executor.clone(),
                request.provider.clone().into(),
            ))
        })?;
        let attachments = crate::model_bridge::service::attachment_reader(
            &context,
            self.attachments.clone(),
        )?;
        Ok(Ok(crate::model_bridge::service::Backend {
            factory: Factories::Pool(pool),
            alias: request.provider.model_id(&request.model),
            owner: self.owner.clone(),
            executor: self.executor.clone(),
            attachments: Some(attachments),
        }))
    }
    fn connection_key(&self, request: &OpenRequest) -> Result<ConnectionKey> {
        validate(&self.descriptor(), &request.provider)?;
        let cache =
            crate::PromptCacheConfig::from_options(&request.provider.options)?;
        cache.validate_responses(self.responses)?;
        let settings = &request.provider;
        Ok(ConnectionKey {
            name: settings.name.clone(),
            endpoint: settings.endpoint.clone(),
            api_key_env: settings.api_key_env.clone(),
            api_key: settings.api_key.clone(),
            connect_ms: settings.timeouts.connect_ms,
            response_headers_ms: settings.timeouts.response_headers_ms,
            read_idle_ms: settings.timeouts.read_idle_ms,
            options: serde_json::to_string(&(
                &settings.options,
                &settings.models,
            ))?,
        })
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
    crate::model_bridge::settings::descriptor(
        magumu_model::settings::descriptor::openai_descriptor(),
    )
}
/// Responses 独立生成参数；连接策略沿用 Provider 所有权
pub fn responses_descriptor() -> Descriptor {
    crate::model_bridge::settings::descriptor(
        magumu_model::settings::descriptor::responses_descriptor(),
    )
}
/// 按 descriptor 校验 provider 的认证、options 和各模型 parameters
///
/// 不发请求；无能力或未知参数为 Configuration/参数校验错误
pub fn validate(
    descriptor: &Descriptor,
    provider: &ProviderConfig,
) -> Result<()> {
    magumu_model::settings::descriptor::validate(
        &crate::model_bridge::settings::neutral_descriptor(descriptor.clone()),
        &provider.clone().into(),
    )
    .map_err(Into::into)
}
impl Descriptor {
    /// 校验 Adapter 描述的身份、能力及参数 Schema，错误沿模型领域类型返回。
    pub fn validate(&self) -> Result<()> {
        crate::model_bridge::settings::neutral_descriptor(self.clone())
            .validate()
            .map_err(Into::into)
    }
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
        paged_factory_contract(&inputs.name, ADAPTER_PROTOCOL_MAJOR),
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
        pools: Rc::new(std::cell::RefCell::new(FactoryCache::default())),
        executor: executor.clone(),
        owner: owner.clone(),
    });
    let factory = adapter.clone().export_owned(
        &executor,
        owner.core_owner(),
        contract(&instance.name, ADAPTER_PROTOCOL_MAJOR).interface,
    )?;
    let paged = Rc::new(PagedAdapterFactory(adapter)).export_owned(
        &executor,
        owner.core_owner(),
        paged_factory_contract(&instance.name, ADAPTER_PROTOCOL_MAJOR)
            .interface,
    )?;
    let discovery = crate::discovery::protocol::export_openai(
        &instance.name,
        &executor,
        owner,
        crate::network_audit::Client::new(instance.application.clone()),
    )?;
    Ok(vec![factory, paged, discovery])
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
    use std::collections::BTreeMap;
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
