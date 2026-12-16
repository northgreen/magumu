//! Authorized frozen pages for the built-in model count capability.
use crate::{Error, LocalFuture, Message, Result};
use composition_compat::{
    GuestContext,
    portable::{CallContext, ServiceRef},
};
use magumu_agent::{execution::CallFailure, model::Request};
pub use magumu_model::service::MAX_PAGED_COUNT_MESSAGES;
use magumu_model::service::{
    CountPageSource, PagedCountFactory, PagedCountFactoryClient,
};
use std::rc::Rc;
use tokio_util::sync::CancellationToken;

/// Maximum retained message allocation per page at the Run boundary.
pub const MAX_PAGE_BYTES: usize = 4 * 1024 * 1024;

/// Distinguishes adapters without a paged counter from a measured input.
#[derive(Debug, PartialEq, Eq)]
pub enum PagedCountOutcome {
    /// The model has no paged count capability.
    Unsupported,
    /// Calibrated count for the complete projection.
    Counted(u64),
}

/// Consume the optional capability bound to the selected model generation.
/// Unsupported models leave the page source untouched.
pub async fn count(
    caller: GuestContext,
    factory: Option<ServiceRef<PagedCountFactory>>,
    alias: String,
    header: Request,
    source: ServiceRef<CountPageSource>,
) -> Result<PagedCountOutcome> {
    let Some(factory) = factory else {
        return Ok(PagedCountOutcome::Unsupported);
    };
    let context = CallContext::caller(caller);
    let count = PagedCountFactoryClient::new(factory.object, context)
        .map_err(super::service::bridge)?
        .count(alias, header, source)
        .await
        .map_err(super::service::bridge)?
        .map_err(super::service::failure)?;
    Ok(PagedCountOutcome::Counted(count))
}

/// Publish a frozen page reader in the worker's existing run scope.
///
/// `next` rechecks authorization for each pull, including EOF. It observes
/// `cancel` and waits for any started reads to drain before returning. The
/// caller awaits the count invocation before closing the scope. Pages must
/// fit both bounds before publication.
pub fn publish_source(
    context: &CallContext,
    cancel: CancellationToken,
    next: impl Fn(CancellationToken) -> LocalFuture<Result<Option<Vec<Message>>>>
    + 'static,
) -> composition_compat::Result<ServiceRef<CountPageSource>> {
    let next = Rc::new(next);
    let source = CountPageSource(Rc::new(move |_, ()| {
        let next = next.clone();
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(Err(CallFailure::cancelled()));
            }
            let page = next(cancel.clone()).await;
            if cancel.is_cancelled() {
                return Ok(Err(CallFailure::cancelled()));
            }
            let page = page.and_then(project_page);
            Ok(page.map_err(super::service::encode_failure))
        })
    }));
    ServiceRef::new(context.publish(Rc::new(source))?)
}

fn project_page(
    page: Option<Vec<Message>>,
) -> Result<Option<Vec<magumu_agent::content::Message>>> {
    let Some(page) = page else {
        return Ok(None);
    };
    if page.is_empty()
        || page.len() > MAX_PAGED_COUNT_MESSAGES
        || crate::compute_payload::capacity(&page) > MAX_PAGE_BYTES
    {
        return Err(Error::ContextBudgetExceeded);
    }
    page.iter()
        .map(super::dto::message)
        .collect::<Result<_>>()
        .map(Some)
}
