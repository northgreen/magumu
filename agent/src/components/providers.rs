//! Provider装配与统一重试；尝试资源先排空再释放配额，协议由core组件解析
//!
//! Provider持有跨模型共享配额，Model只决定身份和预算，Adapter负责协议。
//! 首个已发布事件是不可重放边界；失败只能在此前按策略重试，退避不占并发许可
use crate::*;
use composition_compat::{ExportObject, GuestContext, Object, ObjectRef, component_interface};
use std::{cell::Cell, rc::Rc, sync::Arc};
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;
use tracing::Instrument;
fn bridge(error: composition_compat::Error) -> Error {
    Error::Protocol(format!("Provider组件调用：{error}"))
}
fn foreign(error: impl std::fmt::Display) -> composition_compat::Error {
    composition_compat::Error::InvalidOperation(error.to_string())
}
#[derive(Clone)]
struct Policy {
    budget: Arc<Semaphore>,
    retry: RetryPolicy,
}
struct ProviderModelService {
    application: Application,
    client: Object,
    policy: Policy,
    model: ModelConfig,
    provider: String,
    allows_tools: bool,
}
#[component_interface(namespace = "agent", name = "provider_model_template", version = 1)]
impl ProviderModelService {
    pub async fn tokens(
        &self,
        context: GuestContext,
        input: String,
    ) -> composition_compat::Result<u64> {
        let client = super::adapter::ApiModelServiceClient::new(self.client.clone(), context)?;
        let span = tracing::info_span!("provider_request", provider = %self.provider, model = %self.model.name);
        client.tokens(input).instrument(span).await
    }
    pub async fn generate(
        &self,
        context: GuestContext,
        input: String,
        observer: ObjectRef<super::model::ModelObserver>,
    ) -> composition_compat::Result<String> {
        let span = tracing::info_span!("provider_request", provider = %self.provider, model = %self.model.name);
        let result = generate(self, &context, input, observer.object)
            .instrument(span)
            .await;
        serde_json::to_string(&result).map_err(foreign)
    }
}
struct AttemptObserver {
    observer: Object,
    published: Rc<Cell<bool>>,
    stop: CancellationToken,
}
#[component_interface(namespace = "agent", name = "model_observer", version = 1)]
impl AttemptObserver {
    pub async fn cancelled(&self) -> composition_compat::Result<()> {
        self.stop.cancelled().await;
        Ok(())
    }
    pub async fn push(
        &self,
        caller: GuestContext,
        input: String,
    ) -> composition_compat::Result<()> {
        self.published.set(true);
        super::model::ModelObserverClient::new(self.observer.clone(), caller)?
            .push(input)
            .await
    }
}

pub async fn install(application: &Application, providers: &[ProviderConfig]) -> Result<Models> {
    let mut installed = vec![];
    let result = async {
        let mut models = Models::new();
        for provider in providers {
            provider.validate()?;
            validate_provider(application, provider).await?;
            let policy = Policy {
                budget: Arc::new(Semaphore::new(provider.max_concurrent)),
                retry: provider.retry.clone(),
            };
            for model in &provider.models {
                let alias = provider.model_id(model);
                if application
                    .provider(&super::model::interface(&alias))
                    .await
                    .map_err(bridge)?
                    .is_some()
                {
                    return Err(Error::Configuration("模型服务身份已存在".into()));
                }
                let provider = provider.clone();
                let model = model.clone();
                let policy = policy.clone();
                let service = application
                    .install::<ProviderModelAssembly>(ProviderModelAssemblyInputs {
                        application: application.clone(),
                        provider,
                        model,
                        policy,
                        descriptor: super::model::contract(&alias),
                    })
                    .await
                    .map_err(bridge)?;
                installed.push(service.component);
                models.insert(
                    alias.clone(),
                    super::model::client(application.clone(), &alias),
                );
            }
        }
        Ok(models)
    }
    .await;
    if let Err(error) = result {
        for component in installed.into_iter().rev() {
            if let Err(cleanup) = application.retire(component).await {
                return Err(Error::Protocol(format!(
                    "Provider装配失败：{error}；回收失败：{cleanup}"
                )));
            }
        }
        return Err(error);
    }
    result
}
#[derive(composition_host::Component)]
#[component(contracts=vec![inputs.descriptor.clone()],exports_async=export_provider_model)]
struct ProviderModelAssembly {
    #[inject(identity=super::adapter::contract(&inputs.provider.adapter,inputs.provider.adapter_version).interface)]
    adapter: super::adapter::AdapterFactoryClient,
    #[input]
    application: Application,
    #[input]
    provider: ProviderConfig,
    #[input]
    model: ModelConfig,
    #[input]
    policy: Policy,
    #[input]
    descriptor: composition_compat::Contract,
}
async fn export_provider_model(
    instance: Rc<ProviderModelAssembly>,
    owner: GuestContext,
    executor: composition_compat::LocalExecutor,
) -> composition_compat::Result<Vec<Object>> {
    let object = bind(
        &instance.application,
        owner,
        &executor,
        instance.provider.clone(),
        instance.model.clone(),
        instance.policy.clone(),
        instance.adapter.clone(),
    )
    .await?;
    if object.fingerprint() != instance.descriptor.fingerprint()? {
        return Err(composition_compat::Error::ContractMismatch(
            "Provider模型装配".into(),
        ));
    }
    Ok(vec![object])
}
async fn validate_provider(application: &Application, provider: &ProviderConfig) -> Result<()> {
    let interface = super::adapter::interface(&provider.adapter, provider.adapter_version);
    if application
        .provider(&interface)
        .await
        .map_err(bridge)?
        .is_none()
    {
        return Err(Error::Configuration(format!(
            "缺失Adapter：{} v{}",
            provider.adapter, provider.adapter_version
        )));
    }
    let scope = application
        .scope("provider.validate", vec![interface.clone()])
        .await
        .map_err(bridge)?;
    let result = async {
        let object = scope.require(&interface).await.map_err(bridge)?;
        let descriptor = super::adapter::describe(&scope.context(), &object).await?;
        super::adapter::validate(&descriptor, provider)
    }
    .await;
    let cleanup = scope.close().await.map_err(bridge);
    result.and(cleanup)
}
async fn bind(
    application: &Application,
    owner: GuestContext,
    executor: &composition_compat::LocalExecutor,
    provider: ProviderConfig,
    model: ModelConfig,
    policy: Policy,
    factory: super::adapter::AdapterFactoryClient,
) -> composition_compat::Result<Object> {
    let description = factory.describe().await?;
    let descriptor: super::adapter::Descriptor =
        serde_json::from_str(&description).map_err(foreign)?;
    super::adapter::validate(&descriptor, &provider).map_err(foreign)?;
    let allows_tools = descriptor.capabilities.tools;
    let request = super::adapter::OpenRequest {
        provider: provider.clone(),
        model: model.clone(),
    };
    let client = factory
        .open(serde_json::to_string(&request).map_err(foreign)?)
        .await
        .map_err(|error| {
            if matches!(error, composition_compat::Error::ContractMismatch(_)) {
                foreign("Adapter客户端契约不匹配")
            } else {
                error
            }
        })?
        .object;
    if client.contract().fingerprint()? != super::adapter::client_contract().fingerprint()? {
        return Err(foreign("Adapter客户端契约不匹配"));
    }
    let contract = super::model::contract(&provider.model_id(&model));
    Rc::new(ProviderModelService {
        application: application.clone(),
        client,
        policy,
        model,
        provider: provider.name,
        allows_tools,
    })
    .export_owned(executor, owner.core_owner(), contract.interface)
}
async fn generate(
    service: &ProviderModelService,
    context: &GuestContext,
    input: String,
    observer: Object,
) -> Result<()> {
    let application = &service.application;
    let client = &service.client;
    let model = &service.model;
    let policy = service.policy.clone();
    let allows_tools = service.allows_tools;
    let mut request: ModelRequest = serde_json::from_str(&input)?;
    if !allows_tools && !request.tools.is_empty() {
        return Err(Error::InvalidArguments(
            "Adapter不支持工具调用，请选择无工具角色或支持工具的API type".into(),
        ));
    }
    if request.output_limit.is_some_and(|limit| {
        limit == 0
            || model.max_output_tokens.is_some_and(|max| limit > max)
            || model.output_limit.is_some_and(|cap| limit > cap)
    }) {
        return Err(Error::InvalidArguments("生成输出超过模型限制".into()));
    }
    // Provider限制是所有消费者的上限；null保留不发送限制的语义
    request.output_limit = request.output_limit.or(model.output_limit());
    let input = serde_json::to_string(&request)?;
    let published = Rc::new(Cell::new(false));
    let observer_client = super::model::ModelObserverClient::new(observer.clone(), context.clone())
        .map_err(bridge)?;
    let cancelled = observer_client.cancelled();
    tokio::pin!(cancelled);
    for attempt in 1..=policy.retry.max_attempts {
        let permit = tokio::select! {biased;_=&mut cancelled=>return Err(Error::Cancelled),permit=policy.budget.acquire()=>permit.map_err(|_|Error::Cancelled)?};
        tracing::debug!(
            event = "provider_attempt_started",
            attempt,
            "开始Provider请求尝试"
        );
        let scope = application
            .scope_in(context, "provider.attempt", vec![])
            .await
            .map_err(bridge)?;
        // cancelled等待属于本次尝试；完成时显式唤醒，不能让它反过来阻止Scope清理
        let stop = CancellationToken::new();
        let proxy = attempt_observer(
            application,
            scope.context(),
            observer.clone(),
            published.clone(),
            stop.clone(),
        )
        .map_err(bridge)?;
        let mut cancelled_request = false;
        let result = {
            let started = Cell::new(false);
            let operation = async {
                started.set(true);
                let client =
                    super::adapter::ApiModelServiceClient::new(client.clone(), scope.context())?;
                client.generate(input.clone(), ObjectRef::new(proxy)?).await
            };
            tokio::pin!(operation);
            tokio::select!{biased;_=&mut cancelled=>{cancelled_request=true;stop.cancel();if started.get(){operation.await}else{Err(composition_compat::Error::Closed)}},result=&mut operation=>result}.map_err(bridge)
        };
        stop.cancel();
        let cleanup = scope.close().await.map_err(bridge);
        drop(permit);
        if cancelled_request {
            cleanup?;
            return Err(Error::Cancelled);
        }
        let value = match (result, cleanup) {
            (Ok(value), Ok(())) => value,
            (Err(error), Ok(())) => return Err(error),
            (_, Err(error)) => {
                return Err(Error::PartialEffects(format!(
                    "Provider尝试资源清理失败：{error}"
                )));
            }
        };
        let result: Result<()> = serde_json::from_str(&value)?;
        if !retryable(&result, &policy.retry)
            || published.get()
            || attempt == policy.retry.max_attempts
        {
            return result;
        }
        let delay = retry_delay(&result, &policy.retry, attempt);
        tracing::info!(
            event = "provider_retry_scheduled",
            attempt,
            delay_ms = delay,
            "尚未发布事件，按Provider策略退避"
        );
        tokio::select! {biased;_=&mut cancelled=>return Err(Error::Cancelled),_=tokio::time::sleep(std::time::Duration::from_millis(delay))=>{}}
    }
    unreachable!("尝试次数已在配置边界验证")
}
fn attempt_observer(
    application: &Application,
    owner: GuestContext,
    observer: Object,
    published: Rc<Cell<bool>>,
    stop: CancellationToken,
) -> composition_compat::Result<Object> {
    Rc::new(AttemptObserver {
        observer,
        published,
        stop,
    })
    .export(&application.executor(), owner)
}
fn retryable(result: &Result<()>, policy: &RetryPolicy) -> bool {
    match result {
        Err(Error::ModelHttp { status, .. }) => policy.statuses.contains(status),
        Err(Error::ModelTransport { .. }) => policy.transport_errors,
        _ => false,
    }
}
fn retry_delay(result: &Result<()>, policy: &RetryPolicy, attempt: u32) -> u64 {
    if let Err(Error::ModelHttp {
        retry_after_ms: Some(delay),
        ..
    }) = result
    {
        return (*delay).min(policy.max_delay_ms);
    }
    let base = policy
        .initial_delay_ms
        .saturating_mul(1u64 << attempt.saturating_sub(1).min(16))
        .min(policy.max_delay_ms);
    // 时钟仅提供退避抖动，不参与安全或身份决策
    let jitter = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .subsec_nanos() as u64
        % (base / 4 + 1);
    base.saturating_add(jitter).min(policy.max_delay_ms)
}
