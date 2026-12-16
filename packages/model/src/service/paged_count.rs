use super::{Factory, provider};
use crate::projection::{project_message, project_tools};
use crate::transport::batch_counter::BatchCounter;
use crate::{Error, Result};
use magumu_agent::{content::Message, model::Request};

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
