//! 取消订阅的拥有者负责释放及排空，命令获取在协作取消后真实回收。
use composition_compat::Result;
use composition_compat::portable::CallContext;
use magumu_agent::execution::{CallFailure, CallResult};
use magumu_agent::interfaces::Control;
use std::future::Future;
use tokio_util::sync::CancellationToken;

pub(super) async fn controlled<T, F>(
    context: &CallContext,
    control: &Control,
    work: impl FnOnce(CancellationToken) -> F,
) -> Result<CallResult<T>>
where
    F: Future<Output = CallResult<T>>,
{
    let subscription = control.subscribe(context).await?;
    let cancel = CancellationToken::new();
    let operation = work(cancel.clone());
    tokio::pin!(operation);
    let mut waiting = Box::pin(subscription.wait());
    let result = tokio::select! {
        biased;
        cancelled = &mut waiting => {
            if !matches!(&cancelled, Ok(false)) {
                cancel.cancel();
            }
            let result = operation.await;
            if is_after_send(&result) {
                result
            } else {
                match cancelled {
                    Err(error) => Err(CallFailure::managed(error)),
                    Ok(true) => Err(CallFailure::cancelled()),
                    Ok(false) => result,
                }
            }
        }
        result = &mut operation => {
            let released = subscription.release().await;
            let drained = waiting.await;
            if is_after_send(&result) {
                result
            } else {
                released?;
                drained?;
                result
            }
        }
    };
    let released = subscription.release().await;
    if !is_after_send(&result) {
        released?;
    }
    Ok(result)
}

pub(super) fn is_after_send<T>(result: &CallResult<T>) -> bool {
    matches!(result, Err(failure) if matches!(
        crate::Error::from_call_failure(failure),
        Some(crate::Error::NetworkAuditAfterSend)
    ))
}
