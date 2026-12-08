//! 在撤下旧Adapter之前验证候选工厂，避免坏描述使既有模型进入Failed状态
//!
//! 依赖 Prepared 的受限目录与当前 Provider 定义；预检只 describe/open，不生成
//! 短 Scope 回收候选效果，发现切换与管理记录由 transaction/Manager 负责
use super::*;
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
            != magumu_run_controller::components::adapter::contract(api_type, *version)
                .fingerprint()
                .map_err(bridge)?
        {
            return Err(Error::Configuration(
                "Adapter工厂契约不匹配，\
                请检查模块版本是否与当前宿主一致或重新构建该模块"
                    .into(),
            ));
        }
        let factory =
            magumu_run_controller::components::adapter::AdapterFactoryClient::new_at(
                object,
                context.clone(),
                magumu_run_controller::components::adapter::contract(api_type, *version)
                    .interface,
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
            magumu_run_controller::components::adapter::validate(&descriptor, provider)?;
            if magumu_run_controller::components::providers::readiness(provider)
                != magumu_run_controller::components::providers::Readiness::Ready
            {
                continue;
            }
            for model in &provider.models {
                let request = magumu_run_controller::components::adapter::OpenRequest {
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
                    != magumu_run_controller::components::adapter::client_contract()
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
