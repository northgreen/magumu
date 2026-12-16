//! Resolve missing display headers for exact sources in an authorized page.
use super::*;
use crate::history::HistoryPresentation;

/// Host-only access to legacy display headers.
pub const INTERFACE: &str = "agent.history_presentation_access/v1";

/// The single writer binds source identities before borrowing their messages.
pub trait Backend {
    /// Return one bounded header per source, in request order.
    fn presentations(
        &self,
        grant: HistoryReadGrant,
        sources: Vec<SourceEntry>,
    ) -> LocalFuture<Result<Vec<HistoryPresentation>>>;
}

/// Managed legacy presentation endpoint.
pub struct Service(Rc<dyn Backend>);

impl Service {
    /// Bind the original history authority.
    pub fn new(backend: Rc<dyn Backend>) -> Self {
        Self(backend)
    }
}

#[component_interface(
    namespace = "agent",
    name = "history_presentation_access",
    version = 1
)]
impl Service {
    /// Resolve presentation headers under the page's live grant.
    pub async fn presentations(
        &self,
        grant: HistoryReadGrant,
        sources: Vec<SourceEntry>,
    ) -> composition_compat::Result<Result<Vec<HistoryPresentation>>> {
        Ok(self.0.presentations(grant, sources).await)
    }
}

impl Client {
    pub(super) async fn enrich_window(
        &self,
        grant: &HistoryReadGrant,
        sources: &[SourceEntry],
        page: &mut MetadataWindow,
        backwards: bool,
        budget: PageBudget,
    ) -> Result<HistoryResult<()>> {
        let missing: Vec<_> = page
            .items
            .iter_mut()
            .zip(sources)
            .filter(|(item, _)| item.presentation.is_none())
            .collect();
        if missing.is_empty() {
            return Ok(Ok(()));
        }
        let headers = self
            .presentations(
                grant.clone(),
                missing
                    .iter()
                    .map(|(_, source)| (*source).clone())
                    .collect(),
            )
            .await?;
        if headers.len() != missing.len() {
            return Err(Error::Protocol("历史展示头数量与来源不符".into()));
        }
        for ((item, _), header) in missing.into_iter().zip(headers) {
            item.presentation = Some(header);
        }
        Ok(fit_window(page, backwards, budget.bytes))
    }

    async fn presentations(
        &self,
        grant: HistoryReadGrant,
        sources: Vec<SourceEntry>,
    ) -> Result<Vec<HistoryPresentation>> {
        let scope = self
            .application
            .scope("history.authorized.presentation", vec![INTERFACE.into()])
            .await
            .map_err(bridge)?;
        let result = async {
            let context = scope.context();
            let object = context.require_object(INTERFACE).await?;
            ServiceClient::new(object, context)?
                .presentations(grant, sources)
                .await
        }
        .await
        .map_err(bridge);
        let cleanup = scope.close().await.map_err(bridge);
        let headers = result??;
        cleanup?;
        Ok(headers)
    }
}

fn fit_window(
    page: &mut MetadataWindow,
    backwards: bool,
    budget: usize,
) -> HistoryResult<()> {
    if backwards {
        page.items.reverse();
    }
    let mut bytes = 0;
    for (index, item) in page.items.iter().enumerate() {
        let size = serde_json::to_vec(item)
            .map_err(|_| HistoryError::StorageCorrupt)?
            .len();
        if size > budget - bytes {
            if index == 0 {
                return Err(HistoryError::BudgetExceeded);
            }
            page.continuation = Some(page.items[index - 1].ordinal);
            page.items.truncate(index);
            break;
        }
        bytes += size;
    }
    if backwards {
        page.items.reverse();
    }
    page.bytes = bytes;
    Ok(())
}
