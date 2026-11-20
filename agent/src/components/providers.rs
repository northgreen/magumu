//! Provider装配与统一重试；尝试资源先排空再释放配额，协议由core组件解析
//!
//! Provider持有跨模型共享配额，Model只决定身份和预算，Adapter负责协议。
//! 首个已发布事件是不可重放边界；失败只能在此前按策略重试，退避不占并发许可
use crate::*;
use composition_compat::{Effect, GuestContext, Object, Value as Wire};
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
                let host = application.clone();
                let dependency =
                    super::adapter::interface(&provider.adapter, provider.adapter_version);
                let service = application
                    .provide_with(
                        super::model::contract(&alias),
                        vec![dependency],
                        move |owner, executor| {
                            let (provider, model, policy, host) = (
                                provider.clone(),
                                model.clone(),
                                policy.clone(),
                                host.clone(),
                            );
                            Box::pin(async move {
                                bind(&host, owner, &executor, provider, model, policy).await
                            })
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
) -> composition_compat::Result<Object> {
    let dependency = super::adapter::interface(&provider.adapter, provider.adapter_version);
    let adapter = owner.require_object(&dependency).await?;
    let descriptor = super::adapter::describe(&owner, &adapter)
        .await
        .map_err(foreign)?;
    super::adapter::validate(&descriptor, &provider).map_err(foreign)?;
    let allows_tools = descriptor.capabilities.tools;
    let request = super::adapter::OpenRequest {
        provider: provider.clone(),
        model: model.clone(),
    };
    let Wire::Object(client) = adapter
        .invoke(
            &owner,
            "open",
            vec![Wire::String(
                serde_json::to_string(&request).map_err(foreign)?,
            )],
        )
        .await?
    else {
        return Err(foreign("Adapter.open未返回客户端"));
    };
    if client.contract().fingerprint()? != super::adapter::client_contract().fingerprint()? {
        return Err(foreign("Adapter客户端契约不匹配"));
    }
    let host = application.clone();
    let contract = super::model::contract(&provider.model_id(&model));
    Object::export(executor, owner, contract, move |context, method, args| {
        let (host, client, policy, model) =
            (host.clone(), client.clone(), policy.clone(), model.clone());
        let span =
            tracing::info_span!("provider_request",provider=%provider.name,model=%model.name);
        Box::pin(
            async move {
                if method == "tokens" {
                    return Ok(Effect::read(client.invoke(&context, &method, args).await?));
                }
                let result =
                    generate(&host, &context, &client, args, &model, policy, allows_tools).await;
                Ok(Effect::read(Wire::String(
                    serde_json::to_string(&result).map_err(foreign)?,
                )))
            }
            .instrument(span),
        )
    })
}
async fn generate(
    application: &Application,
    context: &GuestContext,
    client: &Object,
    mut args: Vec<Wire>,
    model: &ModelConfig,
    policy: Policy,
    allows_tools: bool,
) -> Result<()> {
    let Wire::String(input) = &args[0] else {
        unreachable!()
    };
    let mut request: ModelRequest = serde_json::from_str(input)?;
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
    args[0] = Wire::String(serde_json::to_string(&request)?);
    let Wire::Object(observer) = args.remove(1) else {
        unreachable!()
    };
    let published = Rc::new(Cell::new(false));
    let cancelled = observer.invoke(context, "cancelled", vec![]);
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
                scope
                    .call(
                        client,
                        "generate",
                        vec![args[0].clone(), Wire::Object(proxy)],
                    )
                    .await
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
        let Wire::String(value) = value else {
            return Err(Error::Protocol("Adapter客户端终态类型错误".into()));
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
    Object::export(
        &application.executor(),
        owner,
        super::model::observer_contract(),
        move |caller, method, args| {
            let (observer, published, stop) = (observer.clone(), published.clone(), stop.clone());
            Box::pin(async move {
                if method == "cancelled" {
                    stop.cancelled().await;
                    return Ok(Effect::read(Wire::Null));
                }
                published.set(true);
                Ok(Effect::read(observer.invoke(&caller, "push", args).await?))
            })
        },
    )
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
