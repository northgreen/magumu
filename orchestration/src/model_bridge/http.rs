//! 有界HTTP受管桥；调用方已完成Actor费用预留与授权，领域只接收显式能力。
use crate::{Application, ProviderConfig};
use composition_compat::GuestContext;
use composition_compat::portable::{CallContext, ServiceRef};
use magumu_agent::interfaces::{Control, Signal};
use magumu_model::service::{Admission, HttpReply, HttpRequest};
use magumu_model::{Factory, FactoryClient, Failure};
use std::rc::Rc;
use tokio_util::sync::CancellationToken;

pub(crate) type ResponseValidator = Rc<dyn Fn(&[u8]) -> crate::Result<()>>;

pub(crate) async fn request(
    application: &Application,
    providers: &[ProviderConfig],
    caller: Option<&GuestContext>,
    request: HttpRequest,
    cancel: CancellationToken,
    validate: Option<ResponseValidator>,
    map_failure: fn(Failure) -> crate::Error,
) -> crate::Result<HttpReply> {
    let scope = match caller {
        Some(caller) => {
            application.scope_in(caller, "model.http", vec![]).await
        }
        None => application.scope("model.http", vec![]).await,
    }
    .map_err(bridge)?;
    let result = async {
        let context = CallContext::local(
            scope.context(),
            scope.context(),
            application.executor(),
        );
        let factory = Factory::connections(
            providers.iter().cloned().map(Into::into).collect(),
            Some(magumu_model::network_audit::Client::new(
                application.clone(),
            )),
        )
        .map_err(map_failure)?;
        let factory = FactoryClient::new(
            context.publish(Rc::new(factory)).map_err(bridge)?,
            context.clone(),
        )
        .map_err(bridge)?;
        let audit = super::dto::audit(crate::network_audit::correlation());
        let admission = ServiceRef::new(
            context
                .publish(Rc::new(Admission(Rc::new(move |_, _| {
                    let audit = audit.clone();
                    Box::pin(async move { Ok(Ok(audit)) })
                }))))
                .map_err(bridge)?,
        )
        .map_err(bridge)?;
        let control = Control {
            signal: ServiceRef::new(
                context
                    .publish(Rc::new(Signal {
                        stop: CancellationToken::new(),
                        cancel: cancel.clone(),
                    }))
                    .map_err(bridge)?,
            )
            .map_err(bridge)?,
        };
        let validator = match validate {
            Some(validate) => Some(
                ServiceRef::new(
                    context
                        .publish(Rc::new(magumu_model::service::HttpValidator(
                            Rc::new(move |_, body| {
                                let result = validate(&body.0)
                                    .map_err(super::service::encode_failure);
                                Box::pin(async move { Ok(result) })
                            }),
                        )))
                        .map_err(bridge)?,
                )
                .map_err(bridge)?,
            ),
            None => None,
        };
        factory
            .http(request, admission, control, validator)
            .await
            .map_err(bridge)?
            .map_err(|failure| match Failure::from_call_failure(&failure) {
                Some(error) => map_failure(error),
                None => super::service::failure(failure),
            })
    }
    .await;
    cancel.cancel();
    let cleanup = scope.close().await.map_err(bridge);
    result.and_then(|value| cleanup.map(|_| value))
}
fn bridge(_: composition_compat::Error) -> crate::Error {
    crate::Error::Protocol("HTTP受管调用或回收失败".into())
}
