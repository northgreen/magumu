//! 同一授权服务槽先准备入口票据，再提交真实调用，避免core受理后的根绕行。
use super::{GuestContext, Service};
use crate::{
    Error, Result, Value, executor_chain::Source, executor_ingress::Reservation,
};
use composition_core::{BoxFuture, Effect, Key, Operation};
use tokio_util::sync::CancellationToken;

pub(super) async fn call(
    context: &GuestContext,
    key: Key<Service>,
    value: Value,
) -> Result<Value> {
    // 在caller任务中捕获私有延续；core新任务不会继承caller的task_local。
    let source = Source::capture(context.is_cleanup());
    let cancel = CancellationToken::new();
    let prepared = {
        // 准备阶段没有guest副作用；观察者取消时释放尚未受理的排队等待。
        let _cancel_on_drop = cancel.clone().drop_guard();
        context
            .core
            .call(
                key,
                Prepare {
                    context: context.clone(),
                    value,
                    source,
                    cancel,
                },
            )
            .await
            .map_err(Error::from)??
    };
    context.check_grants()?;
    context
        .core
        .call(
            key,
            Invoke {
                context: context.clone(),
                prepared,
            },
        )
        .await
        .map_err(Error::from)?
}
struct Prepared {
    endpoint_identity: u64,
    reservation: Reservation,
    value: Value,
}
struct Prepare {
    context: GuestContext,
    value: Value,
    source: Source,
    cancel: CancellationToken,
}
impl Operation<Service> for Prepare {
    type Output = Result<Prepared>;
    type Metadata = ();
    fn execute(
        self,
        service: &Service,
        _: (),
    ) -> BoxFuture<'_, composition_core::Result<Effect<Self::Output>>> {
        let endpoint = service.0.clone();
        Box::pin(async move {
            // 只读准备不执行guest处理器，也没有undo；取消回复会归还票据。
            let reservation = tokio::select! {
                biased;
                _ = self.cancel.cancelled() => Err(Error::Closed),
                result = endpoint.reserve_from(&self.context, &self.value, self.source) => result,
            };
            let prepared = reservation.map(|reservation| Prepared {
                endpoint_identity: endpoint.identity(),
                reservation,
                value: self.value,
            });
            Ok(Effect::read(prepared))
        })
    }
}
struct Invoke {
    context: GuestContext,
    prepared: Prepared,
}
impl Operation<Service> for Invoke {
    type Output = Result<Value>;
    type Metadata = ();
    fn execute(
        self,
        service: &Service,
        _: (),
    ) -> BoxFuture<'_, composition_core::Result<Effect<Self::Output>>> {
        let endpoint = service.0.clone();
        Box::pin(async move {
            // 实际调用再次经core复核caller/owner/代次，原槽身份也须仍然一致。
            if endpoint.identity() != self.prepared.endpoint_identity {
                return Ok(Effect::read(Err(Error::Core(
                    composition_core::Error::StaleActivation,
                ))));
            }
            endpoint
                .call_reserved(
                    self.context,
                    self.prepared.value,
                    self.prepared.reservation,
                )
                .await
                .map_err(crate::core_error)
        })
    }
}
#[cfg(test)]
#[path = "service_call_tests.rs"]
mod tests;
