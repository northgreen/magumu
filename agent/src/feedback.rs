//! 瞬时事件失败触发取消，已经接受的提供者仍由调用者等待排空。
use crate::execution::{CallFailure, CallResult};
use crate::interfaces::{Control, Events, EventsClient};
use composition_compat::Result;
use composition_compat::portable::{CallContext, ServiceRef};
use std::cell::RefCell;
use std::rc::Rc;

#[derive(Clone, Default)]
pub(crate) struct Feedback(Rc<RefCell<Option<CallFailure>>>);
impl Feedback {
    pub fn failure(&self) -> Option<CallFailure> {
        self.0.borrow().clone()
    }
    pub fn publish(
        &self,
        context: &CallContext,
        events: ServiceRef<Events>,
        control: Control,
    ) -> Result<ServiceRef<Events>> {
        let state = self.clone();
        let relay = Events(Rc::new(move |ctx, event| {
            let (state, events, control) =
                (state.clone(), events.clone(), control.clone());
            Box::pin(async move {
                let result: CallResult<()> = async {
                    EventsClient::new(events.object, ctx.clone())
                        .map_err(CallFailure::managed)?
                        .publish(event)
                        .await
                        .map_err(CallFailure::managed)?
                }
                .await;
                if let Err(error) = &result {
                    state.0.borrow_mut().get_or_insert(error.clone());
                    let _ = control.cancel(&ctx).await;
                }
                Ok(result)
            })
        }));
        ServiceRef::new(context.publish(Rc::new(relay))?)
    }
}
