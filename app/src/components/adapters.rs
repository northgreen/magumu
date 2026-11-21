//! 在撤下旧Adapter之前验证候选工厂，避免坏描述使既有模型进入Failed状态
use super::*;
pub(super) async fn preflight(
    application: &Application,
    prepared: &Prepared,
    providers: &[ProviderConfig],
) -> Result<()> {
    let ComponentTarget::Adapter { api_type, version } = &prepared.config.target else {
        return Ok(());
    };
    let scope = application
        .scope("app.adapter.preflight", prepared.config.requires.clone())
        .await
        .map_err(bridge)?;
    let result = async {
        let context = scope.context().with_interfaces(prepared.interfaces.clone());
        let object = if let Some(library) = &prepared.library {
            library
                .object(&application.executor(), context.clone())
                .map_err(bridge)?
        } else {
            let value = context
                .invoke(
                    prepared
                        .probe
                        .clone()
                        .ok_or_else(|| Error::Configuration("Adapter无工厂".into()))?,
                    Wire::Null,
                )
                .await
                .map_err(bridge)?;
            let Wire::Object(object) = value else {
                return Err(Error::Configuration("Adapter工厂须返回自描述Object".into()));
            };
            object
        };
        if object.contract().fingerprint().map_err(bridge)?
            != next_agent::components::adapter::contract(api_type, *version)
                .fingerprint()
                .map_err(bridge)?
        {
            return Err(Error::Configuration("Adapter工厂契约不匹配".into()));
        }
        let factory = next_agent::components::adapter::AdapterFactoryClient::new_at(
            object,
            context.clone(),
            next_agent::components::adapter::contract(api_type, *version).interface,
        )
        .map_err(bridge)?;
        let description = factory.describe().await.map_err(bridge)?;
        let descriptor: next_agent::components::adapter::Descriptor =
            serde_json::from_str(&description)?;
        descriptor.validate()?;
        for provider in providers.iter().filter(|provider| {
            provider.adapter == *api_type && provider.adapter_version == *version
        }) {
            next_agent::components::adapter::validate(&descriptor, provider)?;
            for model in &provider.models {
                let request = next_agent::components::adapter::OpenRequest {
                    provider: provider.clone(),
                    model: model.clone(),
                };
                let client = factory
                    .open(serde_json::to_string(&request)?)
                    .await
                    .map_err(|error| {
                        if matches!(error, composition_compat::Error::ContractMismatch(_)) {
                            Error::Configuration("Adapter客户端契约不匹配".into())
                        } else {
                            bridge(error)
                        }
                    })?
                    .object;
                if client.contract().fingerprint().map_err(bridge)?
                    != next_agent::components::adapter::client_contract()
                        .fingerprint()
                        .map_err(bridge)?
                {
                    return Err(Error::Configuration("Adapter客户端契约不匹配".into()));
                }
            }
        }
        Ok(())
    }
    .await;
    let cleanup = scope.close().await.map_err(bridge);
    result.and(cleanup)
}
