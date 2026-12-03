use crate::*;
use composition_compat::portable::{CallContext, ServiceRef};
use composition_compat::{GuestContext, LocalExecutor};
use magumu_agent::interfaces as k;
use magumu_model::{Factory, FactoryClient, service::Admission};
use std::rc::Rc;

pub(crate) async fn discover(
    application: &Application,
    owner: GuestContext,
    caller: GuestContext,
    executor: LocalExecutor,
    request: crate::discovery::protocol::Request,
    cancellation: crate::components::control::CancellationServiceClient,
) -> Result<crate::discovery::Candidates> {
    let provider = magumu_model::ProviderSettings {
        name: request.provider.clone(),
        adapter: magumu_model::settings::descriptor::OPENAI.into(),
        adapter_version: 0,
        endpoint: request.provider_endpoint,
        api_key_env: request.api_key_env,
        api_key: request.api_key.map(super::settings::credential),
        timeouts: magumu_model::ModelTimeouts {
            connect_ms: request.timeouts.connect_ms,
            response_headers_ms: request.timeouts.response_headers_ms,
            read_idle_ms: request.timeouts.read_idle_ms,
        },
        retry: Default::default(),
        max_concurrent: 1,
        options: serde_json::json!({}),
        discovery: Some(request.settings.into()),
        models: vec![],
    };
    let context = CallContext::local(caller, owner, executor);
    let factory = Factory::new(
        vec![provider],
        Some(magumu_model::network_audit::Client::new(
            application.clone(),
        )),
    )?;
    let factory = FactoryClient::new(
        context.publish(Rc::new(factory)).map_err(bridge)?,
        context.clone(),
    )
    .map_err(bridge)?;
    let audit = super::dto::audit(crate::network_audit::correlation());
    let attempt = audit.attempt.max(1);
    let admission = ServiceRef::new(
        context
            .publish(Rc::new(Admission(Rc::new(move |_, _| {
                let audit = audit.clone();
                Box::pin(async move { Ok(Ok(audit)) })
            }))))
            .map_err(bridge)?,
    )
    .map_err(bridge)?;
    let signal = k::Signal::default();
    let token = signal.cancel.clone();
    let control = k::Control {
        signal: ServiceRef::new(
            context.publish(Rc::new(signal)).map_err(bridge)?,
        )
        .map_err(bridge)?,
    };
    let operation =
        factory.discover(request.provider, admission, control, attempt);
    tokio::pin!(operation);
    let result = tokio::select! {
        result = &mut operation => result,
        _ = cancellation.wait() => { token.cancel(); operation.await },
    }
    .map_err(bridge)?
    .map_err(super::service::failure)?;
    Ok(crate::discovery::Candidates {
        models: result
            .models
            .into_iter()
            .map(|value| crate::discovery::Candidate { id: value.id })
            .collect(),
        pages: result.pages,
    })
}
fn bridge(error: composition_compat::Error) -> Error {
    Error::Protocol(format!("模型发现受管桥：{error}"))
}
