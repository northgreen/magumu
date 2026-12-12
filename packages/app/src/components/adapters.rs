//! 在撤下旧Adapter之前验证候选工厂，避免坏描述使既有模型进入Failed状态
//!
//! 依赖 Prepared 的受限目录与当前 Provider 定义；预检只 describe/open，不生成
//! 短 Scope 回收候选效果，发现切换与管理记录由 transaction/Manager 负责
use super::*;
use magumu_run_controller::components::{adapter, providers};
/// 以短Scope检查describe/open与既有Provider兼容性，正常返回前等待Scope关闭
/// 不运行模型generate；预检或清理失败原样返回，旧Adapter尚未撤下
pub(super) async fn preflight(
    application: &Application,
    prepared: &Prepared,
    providers: &[ProviderConfig],
) -> Result<()> {
    let ComponentTarget::Adapter { api_type, version } =
        &prepared.config.target
    else {
        return Ok(());
    };
    let scope = application
        .scope("app.adapter.preflight", prepared.config.requires.clone())
        .await
        .map_err(bridge)?;
    let result = async {
        let context =
            scope.context().with_interfaces(prepared.interfaces.clone());
        let object = if let Some(library) = &prepared.library {
            library
                .object_async(&application.executor(), context.clone())
                .await
                .map_err(bridge)?
        } else {
            let value = context
                .invoke(
                    prepared.probe.clone().ok_or_else(|| {
                        Error::Configuration("Adapter无工厂".into())
                    })?,
                    Wire::Null,
                )
                .await
                .map_err(bridge)?;
            let Wire::Object(object) = value else {
                return Err(Error::Configuration(
                    "Adapter工厂须返回自描述Object".into(),
                ));
            };
            object
        };
        if object.contract().fingerprint().map_err(bridge)?
            != adapter::contract(api_type, *version)
                .fingerprint()
                .map_err(bridge)?
        {
            return Err(Error::Configuration(
                "Adapter工厂契约不匹配，\
                请检查模块版本是否与当前宿主一致或重新构建该模块"
                    .into(),
            ));
        }
        let factory = adapter::AdapterFactoryClient::new_at(
            object,
            context.clone(),
            adapter::contract(api_type, *version).interface,
        )
        .map_err(bridge)?;
        let descriptor = factory.describe().await.map_err(bridge)?;
        if let Some(published) = &prepared.adapter_schemas
            && (published.options != descriptor.options
                || published.parameters != descriptor.parameters)
        {
            return Err(Error::Configuration(
                "Adapter代码描述与离线配置Schema不一致".into(),
            ));
        }
        descriptor.validate()?;
        for provider in providers.iter().filter(|provider| {
            provider.adapter == *api_type
                && (provider.adapter_version == 0
                    || provider.adapter_version == *version)
        }) {
            adapter::validate(&descriptor, provider)?;
            if providers::readiness(provider) != providers::Readiness::Ready {
                continue;
            }
            for model in &provider.models {
                let request = adapter::OpenRequest {
                    provider: provider.clone(),
                    model: model.clone(),
                };
                let client = factory
                    .open(request)
                    .await
                    .map_err(|error| {
                        if matches!(
                            error,
                            composition_compat::Error::ContractMismatch(_)
                        ) {
                            Error::Configuration(
                                "Adapter客户端契约不匹配".into(),
                            )
                        } else {
                            bridge(error)
                        }
                    })??
                    .object;
                if client.contract().fingerprint().map_err(bridge)?
                    != adapter::client_contract()
                        .fingerprint()
                        .map_err(bridge)?
                {
                    return Err(Error::Configuration(
                        "Adapter客户端契约不匹配".into(),
                    ));
                }
            }
        }
        Ok(())
    }
    .await;
    let cleanup = scope.close().await.map_err(bridge);
    result.and(cleanup)
}

/// 提交前冻结已经发布的相关模型身份，避免把停用模型纳入等待。
pub(super) async fn capture_dependents(
    application: &Application,
    target: &ComponentTarget,
    providers: &[ProviderConfig],
) -> Result<Vec<(String, composition_core::BindingId)>> {
    let ComponentTarget::Adapter { api_type, version } = target else {
        return Ok(vec![]);
    };
    let mut dependents = Vec::new();
    for provider in providers.iter().filter(|provider| {
        provider.adapter == *api_type
            && (provider.adapter_version == 0
                || provider.adapter_version == *version)
            && providers::readiness(provider) == providers::Readiness::Ready
    }) {
        for model in &provider.models {
            let alias = provider.model_id(model);
            let interface =
                magumu_run_controller::components::model::interface(&alias);
            if let Some(binding) =
                application.provider(&interface).await.map_err(bridge)?
            {
                dependents.push((alias, binding));
            }
        }
    }
    Ok(dependents)
}

/// 只等待原来已发布的模型重建；通知负责唤醒，快照确认真实提交代次。
pub(super) async fn wait_dependents(
    application: &Application,
    adapter: composition_core::ServiceKey,
    candidate: composition_core::FiberId,
    dependents: &[(String, composition_core::BindingId)],
) -> Result<()> {
    use composition_core::{BindingId, FiberState, View};
    if dependents.is_empty() {
        return Ok(());
    }
    let runtime = application.runtime();
    let mut changes = runtime.subscribe_lifecycle();
    let mut expected = None;
    loop {
        let snapshot = application.status().await.map_err(bridge)?;
        let status = live_status(&snapshot, candidate, "Adapter")?;
        let binding = BindingId {
            fiber: candidate,
            epoch: status.epoch,
        };
        if *expected.get_or_insert(binding) != binding
            || runtime
                .provider(adapter, View::default())
                .await
                .map_err(|error| bridge(error.into()))?
                != Some(binding)
        {
            return Err(Error::Protocol(
                "等待模型期间Adapter候选已被替换".into(),
            ));
        }
        let mut ready = status.state == FiberState::Active;
        for (alias, previous) in dependents {
            let model = live_status(&snapshot, previous.fiber, alias)?;
            ready &= model.state == FiberState::Active
                && model.epoch > previous.epoch
                && model.dependencies.contains(&(adapter, binding));
        }
        if ready {
            return Ok(());
        }
        changes.changed().await.map_err(|_| {
            Error::Protocol("等待Provider模型时生命周期通道已关闭".into())
        })?;
    }
}

fn live_status<'a>(
    snapshot: &'a composition_core::Snapshot,
    id: composition_core::FiberId,
    label: &str,
) -> Result<&'a composition_core::Status> {
    use composition_core::FiberState;
    let status = snapshot.get(id).ok_or_else(|| {
        Error::Protocol(format!("等待模型就绪时 {label} 已Removed"))
    })?;
    if status.retired
        || matches!(status.state, FiberState::Failed | FiberState::Faulted)
    {
        return Err(Error::Protocol(format!(
            "等待模型就绪时 {label} 状态为 {:?}，retired={}：{:?}",
            status.state, status.retired, status.error,
        )));
    }
    Ok(status)
}
