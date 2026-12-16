//! 宏生成模型工厂；HTTP对象保持在提供者内部，调用沿core受管能力。
mod attempt;
mod calibration;
pub use calibration::CalibrationStore;
mod control;
pub(crate) mod counting;
pub use counting::{CountingInput, TokenWeights};
mod discovery;
mod generate;
mod http;
pub use http::{HttpReply, HttpRequest, HttpValidator, HttpValidatorClient};
mod managed;
pub use managed::{
    Counter, CounterClient, ProviderBinding, ProviderFactory,
    ProviderFactoryClient,
};
mod paged_count;
pub use paged_count::{
    CountPageSource, CountPageSourceClient, MAX_PAGED_COUNT_MESSAGES,
    PagedCount, PagedCountFactory, PagedCountFactoryClient,
};
mod provider;
use crate::{Error, ProviderSettings, Result};
use composition_compat::component_interface;
use composition_compat::portable::{CallContext, ServiceRef};
use composition_compat::{ComponentValue, Data, PortableValue};
use magumu_agent::execution::CallResult;
use magumu_agent::interfaces::{AttachmentReader, Control, Handler, Model};
use std::{collections::BTreeMap, rc::Rc};

/// 首次和每次重试都携带实际模型及请求身份。
#[derive(Clone, Debug, ComponentValue, PortableValue)]
#[component_value(name = "model.attempt", version = 1)]
pub struct Attempt {
    /// 本次实际尝试使用的模型身份；通用 HTTP 路径使用 Provider 名或 `http.head`。
    pub model: String,
    /// 当前逻辑请求身份；生成重试沿用该身份。
    pub request: String,
    /// 从 1 开始的实际尝试序号；内部 u64 计数投影至此时饱和到 u32 上限。
    pub ordinal: u32,
}
/// 外围明确绑定预算、冻结状态及执行身份；返回有界中立关联。
pub struct Admission(pub Handler<(Attempt, Control), crate::AuditLink>);
#[component_interface(
    namespace = "model",
    name = "admission",
    version = 1,
    portable
)]
impl Admission {
    /// 在传入的受管调用上下文中执行外围准入，返回本次尝试的审计关联。
    /// 首次与重试均调用此入口；预算与冻结裁决由绑定的处理器执行。
    pub async fn admit(
        &self,
        context: CallContext,
        attempt: Attempt,
        control: Control,
    ) -> composition_compat::Result<CallResult<crate::AuditLink>> {
        (self.0)(context, (attempt, control)).await
    }
}
/// 能力绑定与模型配置分别冻结，附件读取能力只授予本模型调用。
#[derive(Clone, ComponentValue, PortableValue)]
#[component_value(name = "model.bindings", version = 1)]
pub struct Bindings {
    /// 每次实际网络尝试前执行的受管准入能力。
    pub admission: ServiceRef<Admission>,
    /// 本模型调用可用的受管附件读取能力；`None` 表示未授予。
    pub attachments: Option<ServiceRef<AttachmentReader>>,
}
struct Catalog {
    http: reqwest::Client,
    http_clients: BTreeMap<String, reqwest::Client>,
    providers: Vec<ProviderSettings>,
    entries: BTreeMap<String, Rc<provider::Entry>>,
    audit: Option<crate::network_audit::Client>,
    quotas: BTreeMap<String, Rc<tokio::sync::Semaphore>>,
}
impl Drop for Catalog {
    fn drop(&mut self) {
        execution_event("drop");
    }
}
fn execution_event(phase: &'static str) {
    tracing::debug!(event = "model_execution_domain", phase,
        thread = ?std::thread::current().id(), "模型执行域事实");
}
/// 工厂构建只检查配置与创建连接池；发布和授权由宿主装配负责。
pub struct Factory(Rc<Catalog>);
impl Factory {
    /// 离线校验 Provider 配置、建立连接池并准备内置协议模型条目。
    /// `audit` 为 `None` 时跳过审计注入；凭据获取与实际发送留待调用时执行。
    pub fn new(
        providers: Vec<ProviderSettings>,
        audit: Option<crate::network_audit::Client>,
    ) -> Result<Self> {
        Self::with_calibration(providers, audit, CalibrationStore::default())
    }
    /// 各工作域复用同连接代次的模型校准，避免计数随执行域漂移。
    pub fn with_calibration(
        providers: Vec<ProviderSettings>,
        audit: Option<crate::network_audit::Client>,
        calibration: CalibrationStore,
    ) -> Result<Self> {
        let mut factory = Self::connections(providers, audit)?;
        let entries = provider::prepare(
            &factory.0.providers,
            factory.0.audit.clone(),
            &factory.0.quotas,
            &calibration,
        )?;
        Rc::get_mut(&mut factory.0).expect("工厂尚未发布").entries = entries;
        execution_event("create");
        Ok(factory)
    }
    /// 仅装配Provider连接，不解释第三方Adapter的聊天options或模型协议。
    pub fn connections(
        providers: Vec<ProviderSettings>,
        audit: Option<crate::network_audit::Client>,
    ) -> Result<Self> {
        crate::settings::validate(&providers)?;
        let http_clients = providers
            .iter()
            .map(|provider| {
                crate::model_timeouts::client(&provider.timeouts)
                    .map(|client| (provider.name.clone(), client))
            })
            .collect::<Result<_>>()?;
        let quotas = providers
            .iter()
            .map(|provider| {
                (
                    provider.name.clone(),
                    Rc::new(tokio::sync::Semaphore::new(
                        provider.max_concurrent,
                    )),
                )
            })
            .collect();
        Ok(Self(Rc::new(Catalog {
            http: crate::model_timeouts::client(
                &crate::ModelTimeouts::default(),
            )?,
            http_clients,
            providers,
            entries: BTreeMap::new(),
            audit,
            quotas,
        })))
    }
}
#[component_interface(
    namespace = "model",
    name = "factory",
    version = 1,
    portable
)]
impl Factory {
    /// 在当前 `CallContext` 所属 Scope 内调用准入及可选正文校验能力。
    /// JSON 请求复用 Provider 并发槽、凭据与超时；HEAD 使用显式来源白名单。
    /// 审计客户端另建 `network.request` Scope，并在请求记录结束后关闭。
    /// `validator` 为 `None` 时仅执行传输边界检查；HEAD 路径跳过正文校验。
    pub async fn http(
        &self,
        context: CallContext,
        request: HttpRequest,
        admission: ServiceRef<Admission>,
        control: Control,
        validator: Option<ServiceRef<HttpValidator>>,
    ) -> composition_compat::Result<CallResult<HttpReply>> {
        http::request(self, context, request, admission, control, validator)
            .await
    }
    /// 查询发布能力与参数Schema，全程保持离线。
    pub fn describe(
        &self,
        model: String,
    ) -> composition_compat::Result<CallResult<Data>> {
        let Some(entry) = self.0.entries.get(&model) else {
            return Ok(Err(Error::NoAvailableModel.into_call_failure()));
        };
        Ok(Ok(Data::from_json(
            serde_json::to_value(&entry.descriptor).map_err(|_| {
                composition_compat::Error::InvalidOperation(
                    "模型能力投影失败".into(),
                )
            })?,
        )?))
    }
    /// 每次打开冻结显式准入能力，返回内核Model契约。
    pub fn open(
        &self,
        context: CallContext,
        model: String,
        bindings: Bindings,
    ) -> composition_compat::Result<CallResult<ServiceRef<Model>>> {
        if !self.0.entries.contains_key(&model) {
            return Ok(Err(Error::NoAvailableModel.into_call_failure()));
        }
        let bound = Rc::new(generate::Bound {
            catalog: self.0.clone(),
            model,
            bindings,
        });
        let service = Model(Rc::new(move |context, input| {
            let bound = bound.clone();
            Box::pin(async move { bound.generate(context, input).await })
        }));
        Ok(Ok(ServiceRef::new(context.publish(Rc::new(service))?)?))
    }
    /// 受管发现复用Provider并发槽和凭据缓存。
    pub async fn discover(
        &self,
        context: CallContext,
        provider: String,
        admission: ServiceRef<Admission>,
        control: Control,
        attempt: u32,
    ) -> composition_compat::Result<CallResult<crate::discovery::Candidates>>
    {
        discovery::discover(
            self, context, provider, admission, control, attempt,
        )
        .await
    }
    /// 按消息、工具、正文或完整请求使用同一计数协议。
    pub fn count(
        &self,
        model: String,
        input: CountingInput,
    ) -> composition_compat::Result<CallResult<u64>> {
        execution_event("count");
        Ok(counting::count(&self.0, &model, input)
            .map_err(Error::into_call_failure))
    }
    /// 为外围用量归因提供纯权重，不改变供应商绝对快照。
    pub fn weights(
        &self,
        request: magumu_agent::model::Request,
    ) -> composition_compat::Result<CallResult<TokenWeights>> {
        Ok(counting::weights(&request).map_err(Error::into_call_failure))
    }
    /// 计数使用与HTTP发送相同的编码投影，图片按独立瓦片公式计入。
    pub fn estimate(
        &self,
        model: String,
        request: magumu_agent::model::Request,
    ) -> composition_compat::Result<CallResult<u64>> {
        let result = (|| {
            let entry =
                self.0.entries.get(&model).ok_or(Error::NoAvailableModel)?;
            entry.estimate(&request)
        })();
        Ok(result.map_err(Error::into_call_failure))
    }
}
