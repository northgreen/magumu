//! 原合同的受管分派；大返回树仅在共享compute预算中编码。
use super::*;
use composition_compat::{Value, portable::CallEffect};
use composition_host::compute::ComputePool;

type Reply = std::result::Result<k::NextTurn, k::CallFailure>;

pub(super) fn publish(
    state: Rc<Adapter>,
    ctx: &CallContext,
) -> composition_compat::Result<ServiceRef<k::TurnSource>> {
    // 编译期证明完整返回树可发送；组件状态仍由创建域持有。
    fn assert_send<T: Send + 'static>() {}
    assert_send::<Reply>();
    let descriptor = state.contracts.turns.clone();
    let handler = Rc::new(move |ctx, method, args| {
        let state = state.clone();
        Box::pin(dispatch(state, ctx, method, args))
            as composition_compat::LocalFuture<_>
    });
    ServiceRef::new(ctx.publish_handler_descriptor(descriptor, handler)?)
}

async fn dispatch(
    state: Rc<Adapter>,
    ctx: CallContext,
    method: String,
    arguments: Vec<Value>,
) -> composition_compat::Result<CallEffect<Value>> {
    let (cursor, _control) = decode(method, arguments)?;
    let result = state
        .next(&ctx, cursor)
        .await
        .map_err(|error| state.failures.encode(error, None));
    let encoded =
        encode(state.worker.client.application().compute(), result).await?;
    Ok(CallEffect::read(encoded))
}

fn decode(
    method: String,
    arguments: Vec<Value>,
) -> composition_compat::Result<(k::facts::Cursor, k::Control)> {
    if method != "next" {
        return Err(composition_compat::Error::UnknownMethod(method));
    }
    let mut arguments = arguments.into_iter();
    let cursor = k::facts::Cursor::from_value(
        arguments
            .next()
            .ok_or(composition_compat::Error::ValueType("argument"))?,
    )?;
    let control = k::Control::from_value(
        arguments
            .next()
            .ok_or(composition_compat::Error::ValueType("argument"))?,
    )?;
    Ok((cursor, control))
}

async fn encode(
    compute: ComputePool,
    reply: Reply,
) -> composition_compat::Result<Value> {
    encode_with(compute, reply, || {}).await
}

async fn encode_with(
    compute: ComputePool,
    reply: Reply,
    before: impl FnOnce() + Send + 'static,
) -> composition_compat::Result<Value> {
    let bytes = { crate::compute_payload::capacity(&reply) };
    compute
        .run(bytes, move || {
            before();
            reply.into_value()
        })
        .await?
}

#[cfg(test)]
#[path = "turn_dispatch_tests.rs"]
mod tests;
