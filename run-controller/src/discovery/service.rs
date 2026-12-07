//! 可信用户显式刷新入口；实际发现经组件协议，共享 Provider 配额及重试。
use super::{Candidates, protocol};
use crate::{Application, Error, ProviderConfig, Result};
use composition_compat::{ExportObject, ObjectRef, component_interface};
use std::{rc::Rc, time::Duration};
use tokio_util::sync::CancellationToken;

fn bridge(error: composition_compat::Error) -> Error {
    Error::Protocol(error.to_string())
}
struct Observer(CancellationToken);
#[component_interface(
    namespace = "agent",
    name = "model_observer",
    version = 4
)]
impl Observer {
    pub fn admit_retry(&self) -> composition_compat::Result<Result<()>> {
        Ok(if self.0.is_cancelled() {
            Err(Error::Cancelled)
        } else {
            Ok(())
        })
    }
    pub async fn cancelled(&self) -> composition_compat::Result<()> {
        self.0.cancelled().await;
        Ok(())
    }
    pub fn push(
        &self,
        _event: crate::ModelEvent,
    ) -> composition_compat::Result<Result<()>> {
        Ok(Err(Error::Protocol("发现不允许模型事件".into())))
    }
}
/// 在当前应用权限下显式刷新待配置候选，不触发生成或改动活跃模型。
/// 调用前须安装 Provider（登记共享配额）；取消后等待组件及 Scope 排空。
pub async fn refresh(
    application: &Application,
    provider: &ProviderConfig,
    cancel: CancellationToken,
) -> Result<Candidates> {
    provider.validate()?;
    let settings = provider.discovery.clone().ok_or_else(|| {
        Error::Configuration("Provider未配置discovery.endpoint".into())
    })?;
    let contract = protocol::contract(&provider.adapter);
    let identity = contract.interface.clone();
    let scope = application
        .scope("models.discover", vec![identity.key()])
        .await
        .map_err(bridge)?;
    let stop = cancel.child_token();
    let result = refresh_in_scope(
        application,
        provider,
        &scope,
        protocol::Request {
            provider: provider.name.clone(),
            provider_endpoint: provider.endpoint.clone(),
            settings,
            api_key_env: provider.api_key_env.clone(),
            api_key: provider.api_key.clone(),
            timeouts: provider.timeouts.clone(),
        },
        identity,
        &stop,
    )
    .await;
    stop.cancel();
    let cleanup = scope.close().await.map_err(bridge);
    match cleanup {
        Ok(()) => result,
        Err(error) => Err(error),
    }
}
async fn refresh_in_scope(
    application: &Application,
    provider: &ProviderConfig,
    scope: &composition_host::Scope,
    request: protocol::Request,
    identity: composition_compat::InterfaceId,
    stop: &CancellationToken,
) -> Result<Candidates> {
    let object = scope.require(&identity.key()).await.map_err(bridge)?;
    let client =
        protocol::DiscoveryClient::new_at(object, scope.context(), identity)
            .map_err(bridge)?;
    // 能力必须由所选组件声明；不使用 Adapter 名称推测协议。
    client.describe().await.map_err(bridge)?;
    let (cancellation, guard) = crate::components::control::export(
        &application.executor(),
        scope.context(),
        stop,
    )?;
    let observer = Rc::new(Observer(stop.clone()))
        .export(&application.executor(), scope.context())
        .map_err(bridge)?;
    let mut attempt = 1u64;
    let policy = magumu_model::retry::CompiledPolicy::new(
        &provider.retry.clone().into(),
    )?;
    let result = loop {
        let permit = crate::components::providers::acquire_budget_cancellable(
            application,
            &provider.name,
            observer.clone(),
            stop,
        )
        .await?;
        let mut correlation = crate::network_audit::correlation();
        // 审计 wire 保留 u32，策略按完整 u64 次数裁决。
        correlation.attempt = attempt.min(u64::from(u32::MAX)) as u32;
        let result = crate::network_audit::correlate(
            correlation,
            client.discover(
                request.clone(),
                ObjectRef::new(cancellation.clone()).map_err(bridge)?,
            ),
        )
        .await
        .map_err(bridge)
        .and_then(|result| result);
        permit.close().await?;
        if let Ok(candidates) = &result {
            candidates.validate(&request.settings)?;
        }
        let failure = result.as_ref().err().and_then(|error| {
            serde_json::to_value(error)
                .ok()
                .and_then(|value| serde_json::from_value(value).ok())
        });
        let Some(failure) = failure else {
            break result;
        };
        // 发现与生成共用首条命中规则，次数和退避均使用所选策略。
        let Some(decision) = policy.select(&failure, false) else {
            break result;
        };
        if decision
            .policy
            .max_attempts
            .is_some_and(|max| attempt >= max)
        {
            break result;
        }
        let delay =
            magumu_model::retry::delay(&failure, decision.policy, attempt);
        tokio::select! {
            biased;
            _ = stop.cancelled() => break Err(Error::Cancelled),
            _ = tokio::time::sleep(Duration::from_millis(delay)) => {}
        }
        attempt = attempt.saturating_add(1);
    };
    // 每个 CancellationService 的长等待在外层 Scope.close 前被显式唤醒。
    drop(guard);
    result
}
