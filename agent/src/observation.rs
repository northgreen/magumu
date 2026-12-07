//! 有界观察器直接施加背压，完整消息独立于瞬时事件保存。
use crate::content::Message;
use crate::execution::*;
use crate::facts::ModelCompleted;
use crate::interfaces::*;
use crate::model::{ModelEvent, StopReason, Usage};
use composition_compat::Result;
use composition_compat::portable::{CallContext, ServiceRef};
use std::cell::RefCell;
use std::rc::Rc;

#[cfg(test)]
pub(crate) const MAX_BODY_BYTES: usize =
    crate::payload_budget::MAX_PAYLOAD_BYTES;
pub(crate) const MAX_CALLS: usize = 64;
struct Observation {
    message: Message,
    usage: Usage,
    payload_bytes: usize,
    usage_bytes: usize,
    failure: Option<CallFailure>,
    closed: bool,
}
impl Default for Observation {
    fn default() -> Self {
        Self {
            message: Message::assistant(),
            usage: Usage::default(),
            payload_bytes: 0,
            usage_bytes: 0,
            failure: None,
            closed: false,
        }
    }
}
#[derive(Clone, Default)]
pub(crate) struct Collector(Rc<RefCell<Observation>>);
impl Collector {
    pub fn publish(
        &self,
        context: &CallContext,
        execution: ExecutionId,
        events: ServiceRef<Events>,
        control: Control,
    ) -> Result<ServiceRef<Observer>> {
        let state = self.clone();
        let observer = Observer(Rc::new(move |ctx, event| {
            let (state, events, control, execution) = (
                state.clone(),
                events.clone(),
                control.clone(),
                execution.clone(),
            );
            Box::pin(async move {
                Ok(state.emit(ctx, event, execution, events, control).await)
            })
        }));
        ServiceRef::new(context.publish(Rc::new(observer))?)
    }
    async fn emit(
        &self,
        ctx: CallContext,
        event: ModelEvent,
        execution: ExecutionId,
        events: ServiceRef<Events>,
        control: Control,
    ) -> CallResult<()> {
        let delta = match &event {
            ModelEvent::Delta(text) => Some(text.len()),
            _ => None,
        };
        if let Err(error) = self.accept(event) {
            if matches!(
                error.kind,
                FailureKind::Protocol | FailureKind::Cancelled
            ) {
                let _ = control.cancel(&ctx).await;
            }
            return Err(error);
        }
        let Some(bytes) = delta else { return Ok(()) };
        let text = {
            let state = self.0.borrow();
            let text = &state.message.text;
            text[text.len() - bytes..].to_owned()
        };
        let result = async {
            EventsClient::new(events.object, ctx.clone())?
                .publish(Event::Delta { execution, text })
                .await
        }
        .await;
        match result.map_err(CallFailure::managed).and_then(|r| r) {
            Ok(()) => Ok(()),
            Err(error) => {
                self.fail(error.clone());
                let _ = control.cancel(&ctx).await;
                Err(error)
            }
        }
    }
    fn accept(&self, event: ModelEvent) -> CallResult<()> {
        let mut state = self.0.borrow_mut();
        let result = state.apply(event);
        if let Err(error) = &result {
            state.failure.get_or_insert(error.clone());
        }
        result
    }
    pub fn fail(&self, error: CallFailure) {
        self.0.borrow_mut().failure.get_or_insert(error);
    }
    pub fn finish(&self) -> ModelCompleted {
        let mut state = self.0.borrow_mut();
        state.closed = true;
        if let Err(error) = validate_message(&state.message) {
            state.failure.get_or_insert(error);
        }
        ModelCompleted {
            message: state.message.clone(),
            usage: state.usage.clone(),
            failure: state.failure.clone(),
        }
    }
}
impl Observation {
    fn apply(&mut self, event: ModelEvent) -> CallResult<()> {
        if self.closed {
            return Err(protocol("observer_closed"));
        }
        if self.message.finish.is_some() {
            return Err(protocol(if matches!(&event, ModelEvent::Finish(_)) {
                "duplicate_finish"
            } else {
                "event_after_finish"
            }));
        }
        if let Some(error) = &self.failure {
            return Err(error.clone());
        }
        let event = match event {
            ModelEvent::Finish(finish) => ModelEvent::Finish(finish.bounded()),
            event => event,
        };
        let replacing_usage = matches!(&event, ModelEvent::Usage(_));
        let retained = self.payload_bytes
            - if replacing_usage { self.usage_bytes } else { 0 };
        let bytes = crate::payload_budget::measure(
            &event,
            crate::payload_budget::MAX_PAYLOAD_BYTES - retained,
        )?;
        match event {
            ModelEvent::Delta(text) => {
                self.message.text.push_str(&text);
            }
            ModelEvent::Content(block) => {
                self.message.content.push(block);
            }
            ModelEvent::Call(call) => {
                if self.message.calls.len() >= MAX_CALLS {
                    return Err(protocol("call_limit"));
                }
                if self.message.calls.iter().any(|item| item.id == call.id) {
                    return Err(protocol("duplicate_call_id"));
                }
                self.message.calls.push(call);
            }
            ModelEvent::Replay(replay) => {
                if self.message.replay.is_some() {
                    return Err(protocol("duplicate_replay"));
                }
                self.message.replay = Some(replay);
            }
            ModelEvent::Finish(finish) => {
                self.message.finish = Some(finish);
                self.payload_bytes = retained + bytes;
                validate_message(&self.message)?;
            }
            ModelEvent::Usage(usage) => {
                usage.validate()?;
                self.usage = usage;
            }
        }
        self.payload_bytes = retained + bytes;
        if replacing_usage {
            self.usage_bytes = bytes;
        }
        Ok(())
    }
}
fn protocol(code: &str) -> CallFailure {
    CallFailure::kernel(
        FailureKind::Protocol,
        code,
        "模型事件违反有界生成或终态契约",
    )
}
fn validate_message(message: &Message) -> CallResult<()> {
    let finish = message
        .finish
        .as_ref()
        .ok_or_else(|| protocol("missing_finish"))?;
    if let Some(error) = finish.failure() {
        return Err(error);
    }
    match (finish.reason, message.calls.is_empty()) {
        (StopReason::ToolUse, false) | (StopReason::Stop, true) => Ok(()),
        _ => Err(protocol("finish_call_mismatch")),
    }
}

#[cfg(test)]
mod payload_tests;
#[cfg(test)]
mod tests;
