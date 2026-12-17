//! 有界交付连续的单消息组，工具组继续使用分页预检。
use super::{AuthorizedHistory, DIRECTORY_PAGE, check_cancel, drain_read};
use crate::compute_payload::Heap;
use magumu_context::frozen_summary::{
    MAX_SUMMARY_GROUP_PAGE_BYTES, MAX_SUMMARY_GROUP_PAGE_ITEMS,
};
use magumu_context::{
    FrozenSummaryGroup, Result, SummaryGroupEnd, SummaryGroupRequest,
};
use magumu_session_api::history::{
    MAX_MESSAGE_BATCH_BYTES, MAX_MESSAGE_BATCH_ITEMS, MessageMetadata,
    PageBudget,
};
use magumu_session_api::{Message, RecoveryError, SourceEntry, SourcePart};
use std::mem::size_of;
use tokio_util::sync::CancellationToken;

impl AuthorizedHistory {
    pub(super) async fn read_standalone_page(
        &self,
        request: SummaryGroupRequest,
        cancel: &CancellationToken,
    ) -> Result<Vec<FrozenSummaryGroup>> {
        check_cancel(cancel)?;
        if request.start >= request.end || request.max_bytes <= 2 {
            return Ok(Vec::new());
        }
        let headers = self.standalone_headers(request, cancel).await?;
        if headers.is_empty() {
            return Ok(Vec::new());
        }
        let budget = PageBudget {
            items: headers.len(),
            bytes: request.max_bytes.saturating_sub(2).min(
                MAX_MESSAGE_BATCH_BYTES
                    .min(MAX_SUMMARY_GROUP_PAGE_BYTES - 2 * headers.len()),
            ),
        };
        let result = drain_read(cancel, async {
            Ok(self
                .client
                .read_messages(&self.view, request.start, budget)
                .await)
        })
        .await?;
        // A later source can fail the batch. Preflight the first group to
        // report its precise error or advance only that group.
        let Ok(Ok(page)) = result else {
            return Ok(Vec::new());
        };
        let mut groups = Vec::with_capacity(page.messages.len());
        let owned_bytes = page.messages.heap().saturating_add(
            groups.capacity() * size_of::<FrozenSummaryGroup>(),
        );
        if owned_bytes > MAX_SUMMARY_GROUP_PAGE_BYTES {
            return Ok(Vec::new());
        }
        for ((source, message), header) in
            page.sources.into_iter().zip(page.messages).zip(headers)
        {
            if !matches_header(&source, &message, &header) {
                return Err(RecoveryError::SourceChanged.into());
            }
            groups.push(FrozenSummaryGroup {
                start: source.ordinal,
                messages: vec![message],
                end: SummaryGroupEnd::Complete,
            });
        }
        check_cancel(cancel)?;
        Ok(groups)
    }

    async fn standalone_headers(
        &self,
        request: SummaryGroupRequest,
        cancel: &CancellationToken,
    ) -> Result<Vec<MessageMetadata>> {
        let items = (request.end - request.start)
            .min(MAX_MESSAGE_BATCH_ITEMS)
            .min(MAX_SUMMARY_GROUP_PAGE_ITEMS);
        let budget = PageBudget {
            items,
            bytes: DIRECTORY_PAGE.bytes,
        };
        let Ok(start) = u64::try_from(request.start) else {
            return Ok(Vec::new());
        };
        let result = drain_read(cancel, async {
            Ok(self
                .client
                .window(&self.view, start.checked_sub(1), false, budget)
                .await)
        })
        .await?;
        let Ok(Ok(mut page)) = result else {
            return Ok(Vec::new());
        };
        let count = page
            .items
            .iter()
            .take(items)
            .zip(start..)
            .take_while(|(item, ordinal)| is_standalone_header(item, *ordinal))
            .count();
        page.items.truncate(count);
        Ok(page.items)
    }
}

fn is_standalone_header(item: &MessageMetadata, ordinal: u64) -> bool {
    item.ordinal == ordinal
        && item.source.part == SourcePart::Message
        && item.source.call.is_none()
        && item.presentation.as_ref().is_some_and(|head| {
            head.role != "tool"
                && head.call_id.is_none()
                && head.call_count == 0
        })
}

fn matches_header(
    source: &SourceEntry,
    message: &Message,
    header: &MessageMetadata,
) -> bool {
    source.ordinal as u64 == header.ordinal
        && source.reference == header.source
        && message.call_id.is_none()
        && message.calls.is_empty()
        && header.presentation.as_ref().is_some_and(|head| {
            message.role == head.role && message.run == head.run
        })
}
