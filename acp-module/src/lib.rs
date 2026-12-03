//! 官方 ACP SDK 的独立动态实现；只消费原宿主的 portable 能力。
mod bridge;
mod callbacks;
mod io;
mod prompt;
mod provider;
mod remote;
mod transport;
use composition_compat::{
    ExportObject,
    portable::{CallContext, ServiceObject, ServiceRef},
};
use magumu_acp_protocol::{Acp, Protocol, Transport};
use magumu_orchestration::{
    LocalFuture, Result,
    components::{execution, execution_observer::Observer},
    module_capabilities::{
        attachments::AttachmentsClient,
        coordinator::{CoordinatorSession, CoordinatorSessionClient},
    },
};
use std::rc::Rc;
use tokio_util::{
    compat::{TokioAsyncReadCompatExt, TokioAsyncWriteCompatExt},
    sync::CancellationToken,
};

/// 只装配 SDK 实现，原 Application 与 Actor 全部留在宿主。
#[derive(composition_compat::Component)]
#[component(portable, input_name = "agent.acp_module.inputs", contracts = contracts(), exports = exports)]
pub struct AcpModule {
    #[inject]
    attachments: AttachmentsClient,
}
fn contracts() -> Vec<composition_compat::Contract> {
    vec![Acp::contract()]
}
fn exports(
    module: Rc<AcpModule>,
    context: CallContext,
) -> composition_compat::Result<Vec<ServiceObject>> {
    Ok(vec![context.publish(Rc::new(Acp(Rc::new(
        Implementation {
            attachments: module.attachments.clone(),
        },
    ))))?])
}
struct Implementation {
    attachments: AttachmentsClient,
}
impl Protocol for Implementation {
    fn serve(
        &self,
        context: CallContext,
        endpoint: ServiceRef<Transport>,
        session: ServiceRef<CoordinatorSession>,
        workspace: magumu_orchestration::protocol::PathValue,
        role: String,
        model: String,
    ) -> LocalFuture<Result<()>> {
        let attachments = self.attachments.clone();
        Box::pin(async move {
            let session =
                CoordinatorSessionClient::new(session.object, context.clone())
                    .map_err(io::foreign)?;
            let lane = Rc::new(tokio::sync::Mutex::new(()));
            let (bridge, broker) = bridge::Bridge::new(
                context.clone(),
                session.clone(),
                attachments,
                lane.clone(),
            );
            let (sdk, pipe) = tokio::io::duplex(65536);
            let (read, write) = tokio::io::split(sdk);
            let stream = agent_client_protocol::ByteStreams::new(
                write.compat_write(),
                transport::LimitedRead::new(read.compat()),
            );
            let connection = provider::serve(
                bridge,
                workspace.try_into().map_err(io::foreign)?,
                role,
                model,
                stream,
            );
            let stop = CancellationToken::new();
            let exchange =
                io::pump(context, endpoint, pipe, lane.clone(), stop.clone());
            let logic = async {
                let result = connection.await.map_err(|_| {
                    magumu_orchestration::Error::Protocol(
                        "ACP服务连接结束".into(),
                    )
                });
                stop.cancel();
                let closed = {
                    let _turn = lane.lock().await;
                    session.close().await.map_err(io::foreign)?
                };
                result.and(closed)
            };
            let ((result, exchanged), ()) =
                tokio::join!(async { tokio::join!(logic, exchange) }, broker);
            result.and(exchanged)
        })
    }
    fn execute(
        &self,
        context: CallContext,
        endpoint: ServiceRef<Transport>,
        input: execution::Input,
        observer: ServiceRef<Observer>,
        images: Vec<composition_compat::Bytes>,
    ) -> LocalFuture<Result<()>> {
        Box::pin(async move {
            let lane = Rc::new(tokio::sync::Mutex::new(()));
            let stop = CancellationToken::new();
            let (sdk, pipe) = tokio::io::duplex(65536);
            let (read, write) = tokio::io::split(sdk);
            let stream = agent_client_protocol::ByteStreams::new(
                write.compat_write(),
                transport::LimitedRead::strict(read.compat()),
            );
            let exchange = io::pump(
                context.clone(),
                endpoint,
                pipe,
                lane.clone(),
                stop.clone(),
            );
            let logic = async {
                let result =
                    remote::run(context, input, observer, images, stream, lane)
                        .await;
                stop.cancel();
                result
            };
            let (result, exchanged) = tokio::join!(logic, exchange);
            result.and(exchanged)
        })
    }
}
fn module() -> composition_native::sdk::Module {
    composition_native::sdk::Module::from_component::<AcpModule>()
}
composition_native::export_async_module!(module);
