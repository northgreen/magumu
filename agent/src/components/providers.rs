//! Provider装配与统一重试；尝试资源先排空再释放配额，协议由core组件解析
//!
//! Provider持有跨模型共享配额，Model只决定身份和预算，Adapter负责协议。
//! 首个已发布事件是不可重放边界；失败只能在此前按策略重试，退避不占并发许可
#[path = "providers/availability.rs"]
mod availability;
use crate::*;
pub use availability::{Readiness, readiness};
use composition_compat::{
    ExportObject, GuestContext, Object, ObjectRef, component_interface,
};
use std::{cell::Cell, rc::Rc};
use tokio_util::sync::CancellationToken;
use tracing::Instrument;
#[cfg(test)]
#[path = "provider_retry_tests.rs"]
mod retry_tests;
#[path = "provider_rules.rs"]
mod rules;
fn bridge(error: composition_compat::Error) -> Error {
    Error::Protocol(format!("Provider组件调用：{error}"))
}
fn foreign(error: impl std::fmt::Display) -> composition_compat::Error {
    composition_compat::Error::InvalidOperation(error.to_string())
}
async fn register_budget(
    application: &Application,
    provider: &ProviderConfig,
) -> Result<()> {
    let scope = application
        .scope(
            "provider.budget.register",
            vec!["agent.provider_budget/v1".into()],
        )
        .await
        .map_err(bridge)?;
    let result = async {
        let object = scope
            .require("agent.provider_budget/v1")
            .await
            .map_err(bridge)?;
        let client = super::provider_budget::ProviderBudgetClient::new(
            object,
            scope.context(),
        )
        .map_err(bridge)?;
        client
            .register(provider.name.clone(), provider.max_concurrent as u32)
            .await
            .map_err(bridge)
    }
    .await;
    let cleanup = scope.close().await.map_err(bridge);
    result.and(cleanup)
}
pub(crate) struct ProviderPermit {
    scope: Option<composition_host::Scope>,
    stop: CancellationToken,
}
impl ProviderPermit {
    pub(crate) async fn close(mut self) -> Result<()> {
        self.stop.cancel();
        self.scope.take().unwrap().close().await.map_err(bridge)
    }
}
impl Drop for ProviderPermit {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}
pub(crate) async fn acquire_budget(
    application: &Application,
    provider: &str,
    observer: Object,
) -> Result<ProviderPermit> {
    acquire_budget_cancellable(
        application,
        provider,
        observer,
        &CancellationToken::new(),
    )
    .await
}
/// 将短作用域排队取消绑定到调用方；调用完成仍独立唤醒配额观察者。
pub(crate) async fn acquire_budget_cancellable(
    application: &Application,
    provider: &str,
    observer: Object,
    cancellation: &CancellationToken,
) -> Result<ProviderPermit> {
    let scope = application
        .scope("provider.budget", vec!["agent.provider_budget/v1".into()])
        .await
        .map_err(bridge)?;
    let stop = cancellation.child_token();
    let observer = Rc::new(AttemptObserver {
        observer,
        published: Rc::new(Cell::new(false)),
        stop: stop.clone(),
    })
    .export(&application.executor(), scope.context())
    .map_err(bridge)?;
    let permit = ProviderPermit {
        scope: Some(scope.clone()),
        stop,
    };
    let result = async {
        let object = scope
            .require("agent.provider_budget/v1")
            .await
            .map_err(bridge)?;
        let client = super::provider_budget::ProviderBudgetClient::new(
            object,
            scope.context(),
        )
        .map_err(bridge)?;
        client
            .acquire(provider.into(), ObjectRef::new(observer).map_err(bridge)?)
            .await
            .map_err(bridge)?
    }
    .await;
    match result {
        Ok(()) => Ok(permit),
        Err(error) => {
            permit.close().await?;
            Err(error)
        }
    }
}
#[derive(Clone)]
struct Policy {
    retry: rules::CompiledPolicy,
    failover: bool,
}
struct ProviderModelService {
    application: Application,
    client: Object,
    policy: Policy,
    model: ModelConfig,
    provider: String,
    allows_tools: bool,
    thinking: Vec<magumu_knowledge::Thinking>,
}
#[component_interface(
    namespace = "agent",
    name = "provider_model_template",
    version = 6
)]
impl ProviderModelService {
    pub async fn tokens(
        &self,
        context: GuestContext,
        input: TokenInput,
    ) -> composition_compat::Result<u64> {
        let client = super::adapter::ApiModelServiceClient::new(
            self.client.clone(),
            context,
        )?;
        let span = tracing::info_span!("provider_request", provider = %self.provider, model = %self.model.name);
        client.tokens(input).instrument(span).await
    }
    pub async fn generate(
        &self,
        context: GuestContext,
        input: ModelRequest,
        observer: ObjectRef<super::model::ModelObserver>,
    ) -> composition_compat::Result<Result<()>> {
        let span = tracing::info_span!("provider_request", provider = %self.provider, model = %self.model.name);
        let result = generate(self, &context, input, observer.object)
            .instrument(span)
            .await;
        Ok(result)
    }
}
struct AttemptObserver {
    observer: Object,
    published: Rc<Cell<bool>>,
    stop: CancellationToken,
}
#[component_interface(
    namespace = "agent",
    name = "model_observer",
    version = 4
)]
impl AttemptObserver {
    pub async fn admit_retry(
        &self,
        caller: GuestContext,
    ) -> composition_compat::Result<Result<()>> {
        super::model::ModelObserverClient::new(self.observer.clone(), caller)?
            .admit_retry()
            .await
    }
    pub async fn cancelled(&self) -> composition_compat::Result<()> {
        self.stop.cancelled().await;
        Ok(())
    }
    pub async fn push(
        &self,
        caller: GuestContext,
        input: ModelEvent,
    ) -> composition_compat::Result<Result<()>> {
        // 在转发前锁存，包括 Usage/End 等非正文事件；下游拒绝或背压
        // 也不允许重放，因为发布动作已经越过可重试边界。
        self.published.set(true);
        super::model::ModelObserverClient::new(self.observer.clone(), caller)?
            .push(input)
            .await
    }
}

/// 按 providers 校验 Adapter 描述并装配模型，返回共享配额的客户端集合
///
/// 不发起生成；失败回收本次已安装的模型组件，清理失败返回 Protocol。
/// 应用级共享 Provider 配额服务及已登记的配额槽保留
/// 客户端按 Adapter 代次绑定；尝试 Scope 先排空再归还许可，首事件后禁止重放
pub async fn install(
    application: &Application,
    providers: &[ProviderConfig],
) -> Result<Models> {
    crate::model_selection::failover::validate(providers)?;
    if !providers.is_empty()
        && application
            .provider("agent.provider_budget/v1")
            .await
            .map_err(bridge)?
            .is_none()
    {
        application
            .install::<super::provider_budget::ProviderBudget>(
                super::provider_budget::ProviderBudgetInputs {
                    slots: Default::default(),
                },
            )
            .await
            .map_err(bridge)?;
    }
    let mut installed = vec![];
    let result = async {
        let mut models = Models::new();
        let mut names = std::collections::BTreeSet::new();
        let mut resolved = Vec::new();
        // 全批先校验纯配置，停用项也必须通过接口和 Schema 校验。
        for provider in providers {
            if !names.insert(provider.name.clone()) {
                return Err(Error::Configuration("Provider名称重复".into()));
            }
            resolved.push(prepare(application, provider).await?);
        }
        validate_failover_readiness(&resolved)?;
        for provider in &resolved {
            if readiness(provider) != Readiness::Ready {
                continue;
            }
            register_budget(application, provider).await?;
            let policy = Policy {
                retry: rules::CompiledPolicy::new(&provider.retry)?,
                failover: resolved
                    .iter()
                    .any(|value| !value.retry.failover.is_empty()),
            };
            for model in &provider.models {
                let alias = provider.model_id(model);
                super::model_directory::declare(application, &alias).await?;
                if application
                    .provider(&super::model::interface(&alias))
                    .await
                    .map_err(bridge)?
                    .is_some()
                {
                    return Err(Error::Configuration(
                        "模型服务身份已存在".into(),
                    ));
                }
                let provider = provider.clone();
                let model = model.clone();
                let policy = policy.clone();
                let service = application
                    .install::<ProviderModelAssembly>(
                        ProviderModelAssemblyInputs {
                            application: application.clone(),
                            provider,
                            model,
                            policy,
                            descriptor: super::model::contract(&alias),
                        },
                    )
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

fn validate_failover_readiness(providers: &[ProviderConfig]) -> Result<()> {
    for source in providers {
        for model in &source.models {
            for target in crate::model_selection::failover::targets(
                providers,
                &source.model_id(model),
            )? {
                let (name, _) = crate::model_catalog::split_reference(&target)?;
                let target = providers
                    .iter()
                    .find(|provider| provider.name == name)
                    .expect("validated failover graph");
                if readiness(target) != Readiness::Ready {
                    return Err(Error::Configuration(format!(
                        "故障转移目标已停用：{name}"
                    )));
                }
            }
        }
    }
    Ok(())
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
/// 解析实际 Adapter 并完成纯配置校验；缺少凭据仍须经过此边界。
/// 此阶段只调用 describe，绝不打开模型或创建网络客户端。
pub async fn prepare(
    application: &Application,
    provider: &ProviderConfig,
) -> Result<ProviderConfig> {
    let mut resolved = provider.clone();
    if resolved.adapter_version == 0 {
        resolved.adapter_version =
            resolve_adapter(application, &resolved.adapter).await?;
    }
    resolved.validate()?;
    validate_provider(application, &resolved).await?;
    rules::CompiledPolicy::new(&resolved.retry)?;
    Ok(resolved)
}

/// 只选实际发布的服务；同名多major明确拒绝，目录声明本身不算存活实现。
async fn resolve_adapter(application: &Application, name: &str) -> Result<u32> {
    let expected = super::adapter::contract(name, 1).interface;
    let mut found = None;
    for contract in application.interfaces().contracts() {
        let interface = &contract.interface;
        if interface.namespace != expected.namespace
            || interface.name != expected.name
        {
            continue;
        }
        if application
            .provider(&interface.key())
            .await
            .map_err(bridge)?
            .is_none()
        {
            continue;
        }
        if found.replace(interface.major).is_some() {
            return Err(Error::Configuration(format!(
                "Adapter引用存在多个major，服务名称须唯一：{name}"
            )));
        }
    }
    found.ok_or_else(|| Error::Configuration(format!("缺失Adapter：{name}")))
}

async fn validate_provider(
    application: &Application,
    provider: &ProviderConfig,
) -> Result<()> {
    let interface =
        super::adapter::interface(&provider.adapter, provider.adapter_version);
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
        let descriptor =
            super::adapter::describe(&scope.context(), &object).await?;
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
    let descriptor = factory.describe().await?;
    super::adapter::validate(&descriptor, &provider).map_err(foreign)?;
    let allows_tools = descriptor.capabilities.tools;
    let thinking = descriptor.capabilities.thinking.clone();
    let request = super::adapter::OpenRequest {
        provider: provider.clone(),
        model: model.clone(),
    };
    let client = factory
        .open(request)
        .await
        .map_err(|error| {
            if matches!(error, composition_compat::Error::ContractMismatch(_)) {
                foreign("Adapter客户端契约不匹配")
            } else {
                error
            }
        })?
        .map_err(foreign)?
        .object;
    if client.contract().fingerprint()?
        != super::adapter::client_contract().fingerprint()?
    {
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
        thinking,
    })
    .export_owned(executor, owner.core_owner(), contract.interface)
}
/// 首条命中规则决定次数及退避；未命中沿用 statuses/transport_errors。
/// max_attempts 包含首次请求；超时、协议、业务及清理错误均不隐式重试。
/// 任意 push 之后禁止重放，重试前已关闭 attempt Scope 并释放并发许可。
/// 排队、执行和退避都观察父调用取消；执行中先停止观察等待再排空 Scope。
async fn generate(
    service: &ProviderModelService,
    context: &GuestContext,
    request: ModelRequest,
    observer: Object,
) -> Result<()> {
    let mut input = prepare_request(service, request)?;
    input.audit.get_or_insert_with(Default::default).request =
        Some(crate::network_audit::next_request());
    let policy = service.policy.clone();
    let published = Rc::new(Cell::new(false));
    let observer_client = super::model::ModelObserverClient::new(
        observer.clone(),
        context.clone(),
    )
    .map_err(bridge)?;
    let cancelled = observer_client.cancelled();
    tokio::pin!(cancelled);
    let mut first_failure = None;
    let mut failures = Vec::new();
    // 每条规则的次数同样包含首次；全局硬上限为配置允许的十次。
    for attempt in 1..=10 {
        input.audit.as_mut().expect("source initialized").attempt = attempt;
        let budget = tokio::select! {
            biased;
            _ = &mut cancelled => return Err(Error::Cancelled),
            scope = acquire_budget(&service.application, &service.provider, observer.clone()) => scope?,
        };
        if attempt > 1 {
            let admission = tokio::select! {
                biased;
                _ = &mut cancelled => Err(Error::Cancelled),
                result = observer_client.admit_retry() => result.map_err(bridge)
                    .and_then(|value| value),
            };
            if let Err(error) = admission {
                budget.close().await?;
                return Err(error);
            }
        }
        tracing::debug!(
            event = "provider_attempt_started",
            attempt,
            "开始Provider请求尝试"
        );
        let result = run_attempt(
            service,
            context,
            input.clone(),
            observer.clone(),
            published.clone(),
            cancelled.as_mut(),
        )
        .await;
        budget.close().await?;
        let Err(error) = &result else {
            return result;
        };
        let failure = RetryFailure::new(error, published.get());
        failures.push(
            crate::model_selection::failover::AttemptFailure::from_error(error),
        );
        let first =
            *first_failure.get_or_insert((failure.kind, failure.http_status));
        tracing::debug!(
            event = "provider_attempt_failed",
            attempt,
            first_error_kind = first.0,
            first_http_status = first.1,
            error_kind = failure.kind,
            http_status = failure.http_status,
            published = failure.published,
            "Provider尝试失败"
        );
        let decision = policy.retry.select(error, published.get());
        let scheduled = decision
            .as_ref()
            .is_some_and(|decision| attempt < decision.policy.max_attempts);
        let delay = decision
            .as_ref()
            .filter(|_| scheduled)
            .map_or(0, |decision| {
                retry_delay(&result, decision.policy, attempt)
            });
        // 自定义Adapter可能自发IO，缺少原生审计记录时Stale保持诊断缺口。
        if let Some(audit) = input.audit.as_ref() {
            let _ =
                crate::network_audit::Client::new(service.application.clone())
                    .retry(
                        audit,
                        crate::network_audit::RetryDecision {
                            scheduled,
                            published: published.get(),
                            delay_ms: delay,
                        },
                    )
                    .await;
        }
        let Some(decision) = decision else {
            return exhausted(
                result,
                policy.failover,
                failures,
                published.get(),
            );
        };
        if attempt >= decision.policy.max_attempts {
            return exhausted(
                result,
                policy.failover,
                failures,
                published.get(),
            );
        }
        tracing::info!(
            event = "provider_retry_scheduled",
            rule_id = decision.rule_id.unwrap_or("default"),
            error_kind = error.kind(),
            http_status = RetryFailure::new(error, published.get()).http_status,
            attempt,
            delay_ms = delay,
            "尚未发布事件，按Provider策略退避"
        );
        tokio::select! {
            biased;
            _ = &mut cancelled => return Err(Error::Cancelled),
            _ = tokio::time::sleep(std::time::Duration::from_millis(delay)) => {},
        }
    }
    unreachable!("尝试次数已在配置边界验证")
}

fn exhausted(
    result: Result<()>,
    failover: bool,
    failures: Vec<crate::model_selection::failover::AttemptFailure>,
    published: bool,
) -> Result<()> {
    if failover
        && !published
        && failures.iter().all(|failure| {
            matches!(
                failure.kind.as_str(),
                "ModelTimeout" | "ModelTransport" | "ModelHttp"
            )
        })
        && failures
            .iter()
            .all(|failure| !matches!(failure.status, Some(401 | 403)))
    {
        return Err(Error::ProviderExhausted {
            failures,
            published,
        });
    }
    result
}

fn prepare_request(
    service: &ProviderModelService,
    mut request: ModelRequest,
) -> Result<ModelRequest> {
    let model = &service.model;
    if let Some(thinking) = &request.thinking {
        crate::thinking::validate_model(model, thinking)?;
        if !service.thinking.contains(thinking) {
            return Err(Error::ThinkingUnsupported {
                model: format!("{}/{}", service.provider, model.name),
                level: thinking.clone(),
            });
        }
    }
    if (!service.allows_tools || model.tools == Some(false))
        && !request.tools.is_empty()
    {
        return Err(Error::InvalidArguments(
            "Adapter不支持工具调用，请选择无工具角色或支持工具的API type"
                .into(),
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
    Ok(request)
}

/// 一次尝试清理完毕后才交还结果；调用级取消始终先唤醒 stop。
async fn run_attempt<F>(
    service: &ProviderModelService,
    context: &GuestContext,
    input: ModelRequest,
    observer: Object,
    published: Rc<Cell<bool>>,
    cancelled: std::pin::Pin<&mut F>,
) -> Result<()>
where
    F: std::future::Future<Output = composition_compat::Result<()>>,
{
    let application = &service.application;
    let scope = application
        .scope_in(context, "provider.attempt", vec![])
        .await
        .map_err(bridge)?;
    // cancelled等待属于本次尝试；完成时显式唤醒，不能让它反过来阻止Scope清理
    let stop = CancellationToken::new();
    let proxy = attempt_observer(
        application,
        scope.context(),
        observer,
        published,
        stop.clone(),
    )
    .map_err(bridge)?;
    let (result, cancelled_request) =
        invoke_attempt(&service.client, &scope, input, proxy, &stop, cancelled)
            .await;
    stop.cancel();
    let cleanup = scope.close().await.map_err(bridge);
    if cancelled_request {
        cleanup?;
        return Err(Error::Cancelled);
    }
    match (result, cleanup) {
        (Ok(value), Ok(())) => value,
        (Err(error), Ok(())) => Err(error),
        (_, Err(error)) => Err(Error::PartialEffects(format!(
            "Provider尝试资源清理失败：{error}"
        ))),
    }
}

async fn invoke_attempt<F>(
    client: &Object,
    scope: &composition_host::Scope,
    input: ModelRequest,
    proxy: Object,
    stop: &CancellationToken,
    cancelled: std::pin::Pin<&mut F>,
) -> (Result<Result<()>>, bool)
where
    F: std::future::Future<Output = composition_compat::Result<()>>,
{
    let started = Cell::new(false);
    let operation = async {
        started.set(true);
        let client = super::adapter::ApiModelServiceClient::new(
            client.clone(),
            scope.context(),
        )?;
        client.generate(input, ObjectRef::new(proxy)?).await
    };
    tokio::pin!(operation);
    let mut cancelled_request = false;
    let result = tokio::select! {
        biased;
        _ = cancelled => {
            cancelled_request = true;
            stop.cancel();
            if started.get() {
                operation.await
            } else {
                Err(composition_compat::Error::Closed)
            }
        },
        result = &mut operation => result,
    };
    (result.map_err(bridge), cancelled_request)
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
pub(crate) fn retryable(result: &Result<()>, policy: &RetryPolicy) -> bool {
    match result {
        Err(Error::ModelHttp { status, .. }) => {
            policy.statuses.contains(status)
        }
        Err(Error::ModelTransport { .. }) => policy.transport_errors,
        _ => false,
    }
}
/// 已解析的 Retry-After 优先（含 0），仅截到 max_delay_ms，不加抖动。
/// 否则 initial * 2^(attempt-1)，指数最多 16，再加 0..=base/4
/// 毫秒时钟抖动；基数和最终结果都截到 max_delay_ms。
pub(crate) fn retry_delay(
    result: &Result<()>,
    policy: &RetryPolicy,
    attempt: u32,
) -> u64 {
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
