//! 同源完整外部 Agent 提供者，不持有 Actor、Application 或私有资源。
use composition_compat::{
    Component, Data, component_interface,
    portable::{CallContext, ServiceRef},
};
use magumu_run_controller::{
    components::{execution::Report, execution_observer::ObserverClient},
    module_capabilities::{cancellation::StopSignal, execution::Provider},
};
use std::{collections::BTreeMap, rc::Rc};

/// 只发布已知 Provider 契约，没有第二个组合根。
#[derive(Component)]
#[component(portable, input_name = "test.external_probe.inputs")]
pub struct ExternalProbe {}
#[component_interface(
    namespace = "test",
    name = "external_probe",
    version = 1,
    portable
)]
impl ExternalProbe {
    /// 返回模块本地真实提供者，供原执行目录显式装配。
    pub fn provider(
        &self,
        context: CallContext,
    ) -> composition_compat::Result<ServiceRef<Provider>> {
        let provider = Provider::new(Rc::new(|context, input, observer| {
            Box::pin(async move {
                let (stop, mut stopped) = tokio::sync::watch::channel(false);
                let signal = context
                    .publish(Rc::new(StopSignal::new(move || {
                        stop.send_replace(true);
                    })))
                    .map_err(foreign)?;
                let observer = ObserverClient::new(observer.object, context)
                    .map_err(foreign)?;
                observer
                    .subscribe_cancel(ServiceRef::new(signal).map_err(foreign)?)
                    .await
                    .map_err(foreign)?;
                observer
                    .text(format!("external:{}:{}", input.run, input.prompt))
                    .await
                    .map_err(foreign)??;
                observer
                    .report(Report {
                        id: "remote-call".into(),
                        title: "真实远端报告".into(),
                        status: "completed".into(),
                        input: Data::Map(BTreeMap::new()),
                        output: Data::Map(BTreeMap::new()),
                    })
                    .await
                    .map_err(foreign)??;
                if input.prompt == "wait-cancel" {
                    if !*stopped.borrow() {
                        stopped.changed().await.map_err(|_| {
                            magumu_run_controller::Error::Interrupted
                        })?;
                    }
                    return Err(magumu_run_controller::Error::Cancelled);
                }
                let allowed = observer
                    .permission(
                        "remote-permission".into(),
                        "read".into(),
                        Data::Map(BTreeMap::new()),
                    )
                    .await
                    .map_err(foreign)??;
                observer
                    .text(format!("permission:{allowed}"))
                    .await
                    .map_err(foreign)??;
                Ok(())
            })
        }));
        ServiceRef::new(context.publish(Rc::new(provider))?)
    }
}
fn foreign(error: impl std::fmt::Display) -> magumu_run_controller::Error {
    magumu_run_controller::Error::Protocol(error.to_string())
}
