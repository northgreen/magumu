//! 通过受管历史门面按组读取同一冻结视图的原文。
use magumu_context::{
    Failure, FrozenSummaryGroup, FrozenSummarySource, LocalFuture, Result,
    SummaryGroupEnd, SummaryGroupRequest, SummaryLimitStage,
};
use magumu_session_api::components::history_access::{Client, ReadView};
use magumu_session_api::history::{
    BodyCursor, BodyField, BodyPage, HistoryError, HistoryPresentation,
    HistoryResult, MessageMetadata, PageBudget,
};
use magumu_session_api::{Id, Message, RecoveryError, SourceEntry, SourcePart};
use std::{collections::HashSet, future::Future, rc::Rc};
use tokio_util::sync::CancellationToken;

const DIRECTORY_PAGE: PageBudget = PageBudget {
    items: 1,
    bytes: 16 * 1024,
};
const BODY_PAGE_BYTES: usize = 64 * 1024;

/// 将摘要读取绑定到已授权的持久视图；发布复核由调用方负责。
pub(in crate::runner) struct HistorySummarySource(Rc<AuthorizedHistory>);

impl HistorySummarySource {
    /// 绑定调用方已经取得的授权视图。
    pub(in crate::runner) fn new(
        client: Client,
        view: ReadView,
        interrupted_end: Option<usize>,
    ) -> Self {
        Self(Rc::new(AuthorizedHistory {
            client,
            view,
            interrupted_end,
        }))
    }
    /// Read one exact source and charge the serialized body before loading it.
    pub(in crate::runner) async fn projection_message(
        &self,
        ordinal: usize,
        max_bytes: usize,
        cancel: &CancellationToken,
    ) -> Result<(SourceEntry, Message)> {
        check_cancel(cancel)?;
        let entry = metadata_at(&*self.0, ordinal, cancel).await?;
        let slot = super::archived_slot::ArchivedMessageSlot::checked(
            entry.source.clone(),
            self.0.view.grant.session,
            &self.0.view.grant.project,
            ordinal,
        )
        .map_err(slot_failure)?;
        self.hydrate_slot(slot, entry, max_bytes, cancel).await
    }

    async fn hydrate_slot(
        &self,
        slot: super::archived_slot::ArchivedMessageSlot,
        entry: Entry,
        max_bytes: usize,
        cancel: &CancellationToken,
    ) -> Result<(SourceEntry, Message)> {
        slot.bind(&self.0.view).map_err(slot_failure)?;
        if slot.entry() != &entry.source {
            return Err(RecoveryError::SourceChanged.into());
        }
        let ordinal = slot.entry().ordinal;
        let mut bytes = 2;
        let request = SummaryGroupRequest {
            start: ordinal,
            end: ordinal.checked_add(1).ok_or(RecoveryError::SourceChanged)?,
            max_bytes,
        };
        let member =
            size_member(&*self.0, entry, &mut bytes, request, cancel).await?;
        let message = read_message(&*self.0, &member, cancel).await?;
        member.check_presentation(&message)?;
        slot.check_body(&message).map_err(slot_failure)?;
        check_cancel(cancel)?;
        Ok((member.entry.source, message))
    }
}

fn slot_failure(error: crate::Error) -> Failure {
    match error {
        crate::Error::Recovery(error) => error.into(),
        error => Failure::Host(Box::new(error)),
    }
}

impl FrozenSummarySource for HistorySummarySource {
    fn read_group(
        &self,
        request: SummaryGroupRequest,
        cancel: CancellationToken,
    ) -> LocalFuture<Result<FrozenSummaryGroup>> {
        let history = self.0.clone();
        Box::pin(async move {
            let interrupted = history.interrupted_end == Some(request.end);
            read_group(&*history, request, interrupted, &cancel).await
        })
    }
}

struct AuthorizedHistory {
    client: Client,
    view: ReadView,
    interrupted_end: Option<usize>,
}

trait History {
    async fn metadata(
        &self,
        after: Option<u64>,
    ) -> Result<Option<MessageMetadata>>;
    async fn size(&self, source: &SourceEntry) -> Result<u64>;
    async fn body(
        &self,
        source: &SourceEntry,
        cursor: Option<BodyCursor>,
        bytes: usize,
    ) -> Result<BodyPage>;
}

impl History for AuthorizedHistory {
    async fn metadata(
        &self,
        after: Option<u64>,
    ) -> Result<Option<MessageMetadata>> {
        let page = history_result(
            self.client
                .window(&self.view, after, false, DIRECTORY_PAGE)
                .await,
        )?;
        if page.items.len() > DIRECTORY_PAGE.items {
            return Err(Failure::Protocol("冻结摘要目录页超额".into()));
        }
        Ok(page.items.into_iter().next())
    }

    async fn size(&self, source: &SourceEntry) -> Result<u64> {
        history_result(
            self.client.message_size(&self.view, source.clone()).await,
        )
    }

    async fn body(
        &self,
        source: &SourceEntry,
        cursor: Option<BodyCursor>,
        bytes: usize,
    ) -> Result<BodyPage> {
        let page = history_result(
            self.client
                .read(
                    &self.view,
                    source.clone(),
                    BodyField::Message,
                    cursor,
                    PageBudget { items: 1, bytes },
                )
                .await,
        )?;
        if page.next.as_ref().is_some_and(|next| {
            next.view != self.view.history
                || next.message != source.reference.message
                || next.field != BodyField::Message
        }) {
            return Err(RecoveryError::SourceChanged.into());
        }
        Ok(page)
    }
}

fn history_result<T>(
    result: magumu_session_api::Result<HistoryResult<T>>,
) -> Result<T> {
    result
        .map_err(|error| Failure::Host(Box::new(error)))?
        .map_err(|error| match error {
            HistoryError::MissingSource => RecoveryError::MissingSource.into(),
            HistoryError::SourceDeleted => RecoveryError::SourceDeleted.into(),
            HistoryError::InvalidCursor => RecoveryError::SourceChanged.into(),
            HistoryError::NotDurable => RecoveryError::NotDurable.into(),
            other => {
                Failure::Protocol(format!("冻结摘要历史读取失败：{other}"))
            }
        })
}

async fn read_group(
    history: &impl History,
    request: SummaryGroupRequest,
    final_interrupted: bool,
    cancel: &CancellationToken,
) -> Result<FrozenSummaryGroup> {
    check_cancel(cancel)?;
    let (members, end) =
        preflight(history, request, final_interrupted, cancel).await?;
    let mut messages = Vec::with_capacity(members.len());
    for member in members {
        let message = read_message(history, &member, cancel).await?;
        member.check_message(&message, messages.first())?;
        messages.push(message);
    }
    check_cancel(cancel)?;
    Ok(FrozenSummaryGroup {
        start: request.start,
        messages,
        end,
    })
}

async fn preflight(
    history: &impl History,
    request: SummaryGroupRequest,
    final_interrupted: bool,
    cancel: &CancellationToken,
) -> Result<(Vec<Member>, SummaryGroupEnd)> {
    if request.start >= request.end {
        return Err(RecoveryError::InvalidSummary.into());
    }
    let first = metadata_at(history, request.start, cancel).await?;
    let mut calls = PendingCalls::new(&first)?;
    let mut bytes = 2;
    let mut members =
        vec![size_member(history, first, &mut bytes, request, cancel).await?];
    for ordinal in request.start + 1..request.end {
        if calls.is_complete() {
            break;
        }
        let next = metadata_at(history, ordinal, cancel).await?;
        if next.head.role != "tool" {
            return Ok((members, SummaryGroupEnd::Interrupted));
        }
        calls.record_receipt(&next)?;
        members.push(
            size_member(history, next, &mut bytes, request, cancel).await?,
        );
    }
    if calls.is_complete() {
        Ok((members, SummaryGroupEnd::Complete))
    } else if final_interrupted {
        Ok((members, SummaryGroupEnd::Interrupted))
    } else {
        Err(RecoveryError::InvalidSummary.into())
    }
}

struct Entry {
    source: SourceEntry,
    head: HistoryPresentation,
}

async fn metadata_at(
    history: &impl History,
    ordinal: usize,
    cancel: &CancellationToken,
) -> Result<Entry> {
    let expected =
        u64::try_from(ordinal).map_err(|_| RecoveryError::InvalidSummary)?;
    let item = drain_read(cancel, history.metadata(expected.checked_sub(1)))
        .await?
        .filter(|item| item.ordinal == expected)
        .ok_or(RecoveryError::MissingSource)?;
    let head = item.presentation.ok_or(RecoveryError::InvalidSummary)?;
    let source = SourceEntry {
        reference: item.source,
        ordinal,
    };
    if source.reference.part != SourcePart::Message {
        return Err(RecoveryError::SourceChanged.into());
    }
    Ok(Entry { source, head })
}

struct PendingCalls {
    owner: u64,
    run: Option<Id>,
    count: usize,
    slots: HashSet<usize>,
}

impl PendingCalls {
    fn new(first: &Entry) -> Result<Self> {
        let head = &first.head;
        if head.role == "tool"
            || head.call_id.is_some()
            || first.source.reference.call.is_some()
            || (head.role != "assistant" && head.call_count != 0)
        {
            return Err(RecoveryError::InvalidSummary.into());
        }
        Ok(Self {
            owner: first.source.reference.message,
            run: head.run,
            count: head.call_count,
            slots: HashSet::new(),
        })
    }

    fn is_complete(&self) -> bool {
        self.slots.len() == self.count
    }

    fn record_receipt(&mut self, entry: &Entry) -> Result<()> {
        let anchor = entry
            .source
            .reference
            .call
            .as_ref()
            .ok_or(RecoveryError::InvalidSummary)?;
        if entry.head.call_count != 0
            || entry.head.run != self.run
            || entry.head.call_id.as_deref()
                != Some(anchor.provider_id.as_str())
            || anchor.owner != self.owner
            || anchor.slot >= self.count
            || !self.slots.insert(anchor.slot)
        {
            return Err(RecoveryError::InvalidSummary.into());
        }
        Ok(())
    }
}

struct Member {
    entry: Entry,
    bytes: usize,
}

async fn size_member(
    history: &impl History,
    entry: Entry,
    total: &mut usize,
    request: SummaryGroupRequest,
    cancel: &CancellationToken,
) -> Result<Member> {
    let bytes = drain_read(cancel, history.size(&entry.source)).await?;
    if bytes == 0 {
        return Err(RecoveryError::SourceChanged.into());
    }
    let comma = *total != 2;
    let actual = *total as u128 + u128::from(comma) + u128::from(bytes);
    if actual > request.max_bytes as u128 {
        return Err(Failure::SummaryLimit {
            stage: SummaryLimitStage::ReadBytes,
            ordinal: request.start,
            actual: usize::try_from(actual).unwrap_or(usize::MAX),
            limit: request.max_bytes,
        });
    }
    *total = actual as usize;
    Ok(Member {
        entry,
        bytes: bytes as usize,
    })
}

impl Member {
    fn check_message(
        &self,
        message: &Message,
        owner: Option<&Message>,
    ) -> Result<()> {
        self.check_identity(message)?;
        let reference = &self.entry.source.reference;
        if let Some(anchor) = &reference.call {
            let id = owner
                .and_then(|message| message.calls.get(anchor.slot))
                .map(|call| call.id.as_str());
            if id != Some(anchor.provider_id.as_str()) {
                return Err(RecoveryError::SourceChanged.into());
            }
        } else if !unique_calls(message) {
            return Err(RecoveryError::InvalidSummary.into());
        }
        Ok(())
    }

    fn check_identity(&self, message: &Message) -> Result<()> {
        self.check_presentation(message)?;
        if magumu_context::digest(std::slice::from_ref(message))
            != self.entry.source.reference.digest
        {
            return Err(RecoveryError::SourceChanged.into());
        }
        Ok(())
    }

    fn check_presentation(&self, message: &Message) -> Result<()> {
        let head = &self.entry.head;
        if message.role != head.role
            || message.run != head.run
            || message.call_id != head.call_id
            || message.calls.len() != head.call_count
        {
            return Err(RecoveryError::SourceChanged.into());
        }
        Ok(())
    }
}

fn unique_calls(message: &Message) -> bool {
    let mut ids = HashSet::new();
    message
        .calls
        .iter()
        .all(|call| ids.insert(call.id.as_str()))
}

async fn read_message(
    history: &impl History,
    member: &Member,
    cancel: &CancellationToken,
) -> Result<Message> {
    let mut raw = Vec::new();
    let mut cursor: Option<BodyCursor> = None;
    loop {
        let remaining = member.bytes - raw.len();
        let budget = remaining.min(BODY_PAGE_BYTES);
        let chunk = cursor.as_ref().map_or(0, |next| next.next_chunk);
        let page = drain_read(
            cancel,
            history.body(&member.entry.source, cursor, budget),
        )
        .await?;
        check_body_page(&page, budget, remaining, chunk)?;
        raw.extend(page.bytes);
        cursor = page.next;
        if cursor.is_none() {
            break;
        }
    }
    Ok(serde_json::from_slice(&raw)?)
}

fn check_body_page(
    page: &BodyPage,
    budget: usize,
    remaining: usize,
    chunk: u64,
) -> Result<()> {
    let bytes = page.bytes.len();
    if bytes == 0
        || bytes > budget
        || match &page.next {
            Some(next) => {
                bytes == remaining || next.next_chunk != chunk.saturating_add(1)
            }
            None => bytes != remaining,
        }
    {
        return Err(RecoveryError::SourceChanged.into());
    }
    Ok(())
}

async fn drain_read<T>(
    cancel: &CancellationToken,
    read: impl Future<Output = Result<T>>,
) -> Result<T> {
    check_cancel(cancel)?;
    let result = read.await;
    check_cancel(cancel)?;
    result
}

fn check_cancel(cancel: &CancellationToken) -> Result<()> {
    if cancel.is_cancelled() {
        return Err(Failure::Cancelled);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    struct SingleMessage {
        message: Message,
        bytes: Vec<u8>,
        reads: Cell<usize>,
    }

    impl SingleMessage {
        fn new(message: Message) -> Self {
            Self {
                bytes: serde_json::to_vec(&message).unwrap(),
                message,
                reads: Cell::new(0),
            }
        }
    }

    impl History for SingleMessage {
        async fn metadata(
            &self,
            after: Option<u64>,
        ) -> Result<Option<MessageMetadata>> {
            assert_eq!(after, Some(6));
            Ok(Some(MessageMetadata {
                presentation: Some(HistoryPresentation::from_message(
                    &self.message,
                )),
                source: magumu_session_api::SourceRef {
                    project: magumu_session_api::ProjectIdentity {
                        id: "isolated".into(),
                    },
                    session: 2,
                    message: 9,
                    part: SourcePart::Message,
                    call: None,
                    digest: magumu_context::digest(std::slice::from_ref(
                        &self.message,
                    )),
                },
                ordinal: 7,
                entity_version: 1,
                created_at: 1,
            }))
        }

        async fn size(&self, source: &SourceEntry) -> Result<u64> {
            assert_eq!(source.ordinal, 7);
            Ok(self.bytes.len() as u64)
        }

        async fn body(
            &self,
            source: &SourceEntry,
            cursor: Option<BodyCursor>,
            bytes: usize,
        ) -> Result<BodyPage> {
            assert_eq!(source.ordinal, 7);
            assert!(cursor.is_none());
            assert_eq!(bytes, self.bytes.len());
            self.reads.set(self.reads.get() + 1);
            Ok(BodyPage {
                bytes: self.bytes.clone(),
                next: None,
            })
        }
    }

    #[tokio::test]
    async fn group_byte_admission_precedes_body_io() {
        let history = SingleMessage::new(Message::text("user", "原文🙂"));
        let actual = history.bytes.len() + 2;
        let mut request = SummaryGroupRequest {
            start: 7,
            end: 8,
            max_bytes: actual - 1,
        };
        let cancel = CancellationToken::new();
        assert_eq!(
            read_group(&history, request, false, &cancel)
                .await
                .unwrap_err(),
            Failure::SummaryLimit {
                stage: SummaryLimitStage::ReadBytes,
                ordinal: 7,
                actual,
                limit: actual - 1,
            },
        );
        assert_eq!(history.reads.get(), 0);
        request.max_bytes = actual;
        let group =
            read_group(&history, request, false, &cancel).await.unwrap();
        assert_eq!(group.start, 7);
        assert_eq!(group.end, SummaryGroupEnd::Complete);
        assert_eq!(group.messages, [history.message]);
        assert_eq!(history.reads.get(), 1);
    }

    #[tokio::test]
    async fn interrupted_final_group_uses_frozen_boundary_without_lookahead() {
        let mut message = Message::text("assistant", "原文");
        message.calls.push(magumu_session_api::ToolCall {
            id: "pending".into(),
            name: "fs.list".into(),
            arguments: serde_json::json!({}),
        });
        // This fixture only permits the metadata read at ordinal 7.
        let history = SingleMessage::new(message);
        let request = SummaryGroupRequest {
            start: 7,
            end: 8,
            max_bytes: history.bytes.len() + 2,
        };
        let cancel = CancellationToken::new();
        assert!(matches!(
            read_group(&history, request, false, &cancel).await,
            Err(Failure::Recovery(RecoveryError::InvalidSummary))
        ));
        assert_eq!(history.reads.get(), 0);
        let group = read_group(&history, request, true, &cancel).await.unwrap();
        assert_eq!(group.end, SummaryGroupEnd::Interrupted);
        assert_eq!(group.messages, [history.message]);
        assert_eq!(history.reads.get(), 1);
    }

    #[tokio::test]
    async fn cancelled_read_drains_before_discarding_the_page() {
        let cancel = CancellationToken::new();
        let drained = Cell::new(false);
        let result = drain_read(&cancel, async {
            cancel.cancel();
            tokio::task::yield_now().await;
            drained.set(true);
            Ok(())
        })
        .await;
        assert_eq!(result, Err(Failure::Cancelled));
        assert!(drained.get());
        let result = drain_read(&cancel, async {
            panic!("cancelled source must not start a new page")
        })
        .await;
        assert_eq!(result as Result<()>, Err(Failure::Cancelled));
    }
}
