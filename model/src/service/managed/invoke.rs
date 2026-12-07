//! 第三方调用观察器锁存所有事件；原始Request和模型能力保持冻结。
use super::*;
use magumu_agent::interfaces::{ModelClient, Observer, ObserverClient};
use std::cell::{Cell, RefCell};

pub(super) async fn invoke(
    context: &CallContext,
    backend: &ServiceRef<Model>,
    request: &Request,
    observer: ServiceRef<Observer>,
    control: Control,
) -> (CallResult<()>, bool) {
    let published = Rc::new(Cell::new(false));
    let rejected = Rc::new(RefCell::new(None));
    let latch = published.clone();
    let failure = rejected.clone();
    let proxy = Observer(Rc::new(move |caller, event| {
        latch.set(true);
        let observer = observer.clone();
        let failure = failure.clone();
        Box::pin(async move {
            let result = async {
                ObserverClient::new(observer.object, caller)?
                    .emit(event)
                    .await
            }
            .await;
            match &result {
                Ok(Err(error)) => {
                    failure.borrow_mut().get_or_insert(error.clone());
                }
                Err(error) => {
                    failure.borrow_mut().get_or_insert_with(|| {
                        CallFailure::managed(error.clone())
                    });
                }
                _ => {}
            }
            result
        })
    }));
    let result = async {
        let observer = ServiceRef::new(context.publish(Rc::new(proxy))?)?;
        // 内核Model契约要求返回前排空已经接受的观察调用。
        ModelClient::new(backend.object.clone(), context.clone())?
            .generate(request.clone(), observer, control)
            .await
    }
    .await;
    let result = result.map_err(CallFailure::managed).and_then(|value| value);
    if super::super::control::is_after_send(&result) {
        return (result, published.get());
    }
    let rejected = rejected.borrow_mut().take();
    (rejected.map_or(result, Err), published.get())
}
