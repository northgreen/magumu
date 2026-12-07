use crate::{Error, Model, ModelEvent, ModelRequest, TokenInput};
use magumu_context::{ContextModel, Failure, SummaryEvent};
use std::rc::Rc;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

pub(super) struct BorrowedModel<'a>(pub &'a dyn Model);
pub(super) struct OwnedModel(pub Rc<dyn Model>);
fn failure(error: Error) -> Failure {
    Failure::Host(Box::new(error))
}
fn input(value: &magumu_context::TokenInput) -> TokenInput {
    match value {
        magumu_context::TokenInput::Text(text) => {
            TokenInput::Text(text.clone())
        }
        magumu_context::TokenInput::Messages(messages) => {
            TokenInput::Messages(messages.clone())
        }
        magumu_context::TokenInput::Tools(tools) => {
            TokenInput::Tools(tools.clone())
        }
        magumu_context::TokenInput::Request { messages, tools } => {
            TokenInput::Request {
                messages: messages.clone(),
                tools: tools.clone(),
            }
        }
    }
}
impl ContextModel for BorrowedModel<'_> {
    fn token_input(
        &self,
        value: &magumu_context::TokenInput,
    ) -> magumu_context::Result<magumu_model::calculation::Snapshot> {
        self.0
            .token_input(&input(value))
            .map(|input| input.snapshot)
            .map_err(failure)
    }
    fn tokens(&self, text: &str) -> usize {
        self.0.tokens(text)
    }
    fn input_tokens(
        &self,
        messages: &[crate::Message],
        tools: &[crate::ToolSpec],
    ) -> magumu_context::Result<usize> {
        self.0.input_tokens(messages, tools).map_err(failure)
    }
}
impl ContextModel for OwnedModel {
    fn token_input(
        &self,
        value: &magumu_context::TokenInput,
    ) -> magumu_context::Result<magumu_model::calculation::Snapshot> {
        BorrowedModel(self.0.as_ref()).token_input(value)
    }
    fn tokens(&self, text: &str) -> usize {
        self.0.tokens(text)
    }
    fn input_tokens(
        &self,
        messages: &[crate::Message],
        tools: &[crate::ToolSpec],
    ) -> magumu_context::Result<usize> {
        self.0.input_tokens(messages, tools).map_err(failure)
    }
    fn estimate(
        &self,
        value: magumu_context::TokenInput,
    ) -> magumu_context::LocalFuture<magumu_context::Result<usize>> {
        let pending = self.0.estimate(input(&value));
        Box::pin(async move { pending.await.map_err(failure) })
    }
    fn generate(
        &self,
        request: ModelRequest,
        events: mpsc::Sender<SummaryEvent>,
        cancel: CancellationToken,
    ) -> magumu_context::LocalFuture<magumu_context::Result<()>> {
        let (sender, mut receiver) = mpsc::channel(32);
        let pending = self.0.generate(request, sender, cancel.clone());
        Box::pin(async move {
            tokio::pin!(pending);
            let forward = async {
                while let Some(event) = receiver.recv().await {
                    let event = match event {
                        ModelEvent::Text(text) => SummaryEvent::Text(text),
                        ModelEvent::Call(call) => SummaryEvent::Call(call),
                        ModelEvent::Finished => SummaryEvent::Finished,
                        ModelEvent::End(finish) => SummaryEvent::End(
                            finish.error().map_or(Ok(()), Err).map_err(failure),
                        ),
                        _ => continue,
                    };
                    if events.send(event).await.is_err() {
                        cancel.cancel();
                        return Err(Failure::Cancelled);
                    }
                }
                Ok(())
            };
            let (result, forwarded) = tokio::join!(&mut pending, forward);
            result.map_err(failure)?;
            forwarded
        })
    }
}
