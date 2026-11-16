use crate::*;
use std::{rc::Rc, sync::Arc};
use tokio::sync::{Semaphore, mpsc};
use tokio_util::sync::CancellationToken;

/// Limit actual provider requests, including compression and requests crossing
/// model changes; counting agent labels alone does not enforce this invariant.
pub(crate) struct LimitedModel {
    pub inner: Rc<dyn Model>,
    pub slots: Arc<Semaphore>,
}
impl Model for LimitedModel {
    fn tokens(&self, text: &str) -> usize {
        self.inner.tokens(text)
    }
    fn generate(
        &self,
        request: ModelRequest,
        events: mpsc::Sender<ModelEvent>,
        cancel: CancellationToken,
    ) -> LocalFuture<Result<()>> {
        let (inner, slots) = (self.inner.clone(), self.slots.clone());
        Box::pin(async move {
            let _permit = tokio::select! {biased;_ = cancel.cancelled()=>return Err(Error::Cancelled),permit=slots.acquire_owned()=>permit.map_err(|_|Error::Interrupted)?};
            inner.generate(request, events, cancel).await
        })
    }
}
