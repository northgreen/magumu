use super::{Factory, provider};
use crate::projection::{project_message, project_tools};
use crate::transport::batch_counter::BatchCounter;
use crate::{Error, Result};
use composition_compat::component_interface;
use composition_compat::portable::{CallContext, ServiceRef};
use magumu_agent::{
    content::Message,
    execution::{CallFailure, CallResult},
    interfaces::Handler,
    model::Request,
};
use std::rc::Rc;

/// Maximum number of projected messages in one managed count page.
pub const MAX_PAGED_COUNT_MESSAGES: usize = 128;

/// Supplies ordered pages from one authorized frozen projection.
pub struct CountPageSource(pub Handler<(), Option<Vec<Message>>>);

#[component_interface(
    namespace = "model",
    name = "count_page_source",
    version = 1,
    portable
)]
impl CountPageSource {
    /// Return a nonempty bounded page, or `None` when the projection ends.
    pub async fn next(
        &self,
        context: CallContext,
    ) -> composition_compat::Result<CallResult<Option<Vec<Message>>>> {
        (self.0)(context, ()).await
    }
}

/// Optional managed count capability alongside the existing Factory contract.
/// Publish it on the same executor and with the same owner as its Factory.
pub struct PagedCountFactory(Rc<Factory>);

impl PagedCountFactory {
    /// Use an existing factory and its current shared calibration.
    pub fn new(factory: Rc<Factory>) -> Self {
        Self(factory)
    }
}

#[component_interface(
    namespace = "model",
    name = "paged_count_factory",
    version = 1,
    portable
)]
impl PagedCountFactory {
    /// Count one frozen projection in this managed invocation. The source
    /// owns authorization and cooperative cancellation, including its EOF
    /// check. The invocation awaits each pull, then drops its counter on exit.
    pub async fn count(
        &self,
        context: CallContext,
        model: String,
        header: Request,
        source: ServiceRef<CountPageSource>,
    ) -> composition_compat::Result<CallResult<u64>> {
        let source = CountPageSourceClient::new(source.object, context)?;
        let result = async {
            let mut count = self
                .0
                .begin_paged_count(&model, &header)
                .map_err(Error::into_call_failure)?;
            drop(header);
            while let Some(page) =
                source.next().await.map_err(CallFailure::managed)??
            {
                if page.is_empty() || page.len() > MAX_PAGED_COUNT_MESSAGES {
                    return Err(Error::InvalidArguments(
                        "分页计数要求非空且有界的消息页".into(),
                    )
                    .into_call_failure());
                }
                count.push(&page).map_err(Error::into_call_failure)?;
            }
            count.finish().map_err(Error::into_call_failure)
        }
        .await;
        Ok(result)
    }
}

/// Offline input estimate for one complete built-in HTTP request, fed in order.
///
/// Retains fixed-size calibration prefixes and counts every encoded item. The
/// caller owns page size, authorization and the lifetime of the frozen view.
/// This counter is local to the factory's execution domain.
#[must_use]
pub struct PagedCount<'a> {
    entry: &'a provider::Entry,
    batch: Result<BatchCounter<'a>>,
    message_error: Option<Error>,
}

impl Factory {
    /// Start an offline estimate for a configured Chat or Responses model.
    /// Supply an empty `header.messages` and feed all messages via
    /// [`PagedCount::push`]. The header supplies tools and request options.
    pub fn begin_paged_count(
        &self,
        model: &str,
        header: &Request,
    ) -> Result<PagedCount<'_>> {
        let entry = self.0.entries.get(model).ok_or(Error::NoAvailableModel)?;
        if !header.messages.is_empty() {
            return Err(Error::InvalidArguments(
                "分页计数的请求头必须使用空消息列表".into(),
            ));
        }
        provider::validate_request(&entry.model, header)?;
        // Full projection reports message errors before tool schema errors.
        let batch = project_tools(&header.tools).map(|tools| {
            BatchCounter::new(entry.protocol.encoder(), &tools, true)
        });
        Ok(PagedCount {
            entry,
            batch,
            message_error: None,
        })
    }
}

impl PagedCount<'_> {
    /// Project a borrowed page. A message projection failure is terminal and
    /// is repeated by `finish`. Encoder errors are resolved at `finish` so
    /// later pages still participate in request-wide validation.
    pub fn push(&mut self, page: &[Message]) -> Result<()> {
        if let Some(error) = &self.message_error {
            return Err(error.clone());
        }
        for message in page {
            let projected = project_message(message, |item| {
                if let Ok(batch) = &mut self.batch {
                    batch.push(std::slice::from_ref(&item));
                }
            });
            if let Err(error) = projected {
                self.message_error = Some(error.clone());
                return Err(error);
            }
        }
        Ok(())
    }

    /// Complete validation and apply the model's current calibration once.
    /// The estimate has the same semantics as [`Factory::estimate`].
    pub fn finish(self) -> Result<u64> {
        let entry = self.entry;
        Ok(entry.estimate_count(&self.snapshot()?))
    }

    fn snapshot(self) -> Result<crate::calculation::Snapshot> {
        if let Some(error) = self.message_error {
            return Err(error);
        }
        self.batch?.finish()
    }
}

#[cfg(test)]
mod tests;
