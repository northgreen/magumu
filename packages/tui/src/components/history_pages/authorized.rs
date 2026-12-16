//! 通过原受管门面读取分页，并核验缓存页的来源。
use crate::history_pages::{Error, Provider};
use magumu_session_api::components::history_access::{Client, ReadView};
use magumu_session_api::history::*;
use magumu_session_api::{LocalFuture, SourceEntry};
use std::{cell::RefCell, rc::Rc};

#[derive(Clone)]
pub(crate) struct Authorized {
    client: Client,
    view: ReadView,
    source: Rc<RefCell<Option<SourceEntry>>>,
}

impl Authorized {
    pub(super) async fn open(
        application: composition_host::Application,
        agent: u64,
        previous: Option<FrozenView>,
    ) -> Result<Self, Error> {
        let client = Client::new(application);
        let mut view = client
            .latest(agent)
            .await
            .map_err(Error::Transport)?
            .map_err(Error::History)?;
        // 回看沿固定水位续读，同时使用当前授权逐页核验。
        if let Some(previous) = previous {
            if previous.scope != view.history.scope {
                return Err(Error::History(HistoryError::InvalidCursor));
            }
            view.history = previous;
        }
        Ok(Self {
            client,
            view,
            source: Rc::new(RefCell::new(None)),
        })
    }

    pub(super) fn select(
        &self,
        metadata: Option<&MessageMetadata>,
    ) -> Result<Option<u64>, Error> {
        let source = metadata
            .map(|item| {
                Ok::<_, Error>(SourceEntry {
                    reference: item.source.clone(),
                    ordinal: usize::try_from(item.ordinal)
                        .map_err(|_| Error::OffsetOverflow)?,
                })
            })
            .transpose()?;
        let message = source.as_ref().map(|entry| entry.reference.message);
        *self.source.borrow_mut() = source;
        Ok(message)
    }

    fn checked(&self, view: &FrozenView) -> Result<&ReadView, Error> {
        if self.view.history != *view {
            return Err(Error::History(HistoryError::InvalidCursor));
        }
        Ok(&self.view)
    }
}

impl Provider for Authorized {
    fn latest(
        &self,
        scope: HistoryScope,
    ) -> LocalFuture<Result<FrozenView, Error>> {
        let current = self.view.history.clone();
        Box::pin(async move {
            if current.scope != scope {
                return Err(Error::History(HistoryError::InvalidCursor));
            }
            Ok(current)
        })
    }

    fn directory(
        &self,
        view: FrozenView,
        cursor: Option<MetadataCursor>,
        budget: PageBudget,
    ) -> LocalFuture<Result<MetadataPage, Error>> {
        let provider = self.clone();
        Box::pin(async move {
            if cursor.as_ref().is_some_and(|cursor| cursor.view != view) {
                return Err(Error::History(HistoryError::InvalidCursor));
            }
            let page = provider
                .window(
                    view.clone(),
                    cursor.map(|cursor| cursor.after_ordinal),
                    false,
                    budget,
                )
                .await?;
            Ok(MetadataPage {
                items: page.items,
                bytes: page.bytes,
                next: page.continuation.map(|after_ordinal| MetadataCursor {
                    view,
                    after_ordinal,
                }),
            })
        })
    }

    fn window(
        &self,
        view: FrozenView,
        anchor: Option<u64>,
        backwards: bool,
        budget: PageBudget,
    ) -> LocalFuture<Result<MetadataWindow, Error>> {
        let provider = self.clone();
        Box::pin(async move {
            if budget.items > 256 {
                return Err(Error::History(HistoryError::InvalidBudget));
            }
            let view = provider.checked(&view)?;
            provider
                .client
                .window(view, anchor, backwards, budget)
                .await
                .map_err(Error::Transport)?
                .map_err(Error::History)
        })
    }

    fn read(
        &self,
        view: FrozenView,
        message: u64,
        cursor: Option<BodyCursor>,
        budget: PageBudget,
    ) -> LocalFuture<Result<BodyPage, Error>> {
        let provider = self.clone();
        Box::pin(async move {
            let view = provider.checked(&view)?;
            let source = provider
                .source
                .borrow()
                .clone()
                .filter(|source| source.reference.message == message)
                .ok_or(Error::History(HistoryError::MissingSource))?;
            provider
                .client
                .read(view, source, BodyField::Content, cursor, budget)
                .await
                .map_err(Error::Transport)?
                .map_err(Error::History)
        })
    }
    fn read_before(
        &self,
        view: FrozenView,
        message: u64,
        before_chunk: Option<u64>,
        budget: PageBudget,
    ) -> LocalFuture<Result<ContentPage, Error>> {
        let provider = self.clone();
        Box::pin(async move {
            provider
                .read_selected_before(view, message, before_chunk, budget)
                .await
        })
    }
}

impl Authorized {
    pub(super) async fn tool_execution(
        &self,
        source: SourceEntry,
        context: u64,
        policy: u64,
    ) -> Result<Option<magumu_session_api::ToolExecution>, Error> {
        for (expected, actual) in [
            (context, self.view.grant.context_revision),
            (policy, self.view.grant.policy_revision),
        ] {
            if expected != actual {
                return Err(Error::Transport(
                    magumu_session_api::Error::Conflict { expected, actual },
                ));
            }
        }
        self.client
            .tool_execution(&self.view, source)
            .await
            .map_err(Error::Transport)
    }

    pub(super) async fn confirm_sources(
        &self,
        sources: Vec<SourceEntry>,
    ) -> Result<(), Error> {
        self.client
            .recheck(&self.view.grant, sources)
            .await
            .map_err(Error::Transport)
    }

    pub(super) async fn prepare_tools(
        &self,
        sources: Vec<SourceEntry>,
    ) -> Result<(u64, super::tool::Presentations), Error> {
        let revision = self.view.grant.context_revision;
        if sources.iter().all(|source| source.reference.call.is_none()) {
            self.confirm_sources(sources).await?;
            return Ok((revision, Default::default()));
        }
        let records = self
            .client
            .tool_presentations(&self.view, sources.clone())
            .await
            .map_err(Error::Transport)?;
        Ok((revision, super::tool::bind_presentations(sources, records)?))
    }
}

impl Authorized {
    async fn read_selected_before(
        &self,
        view: FrozenView,
        message: u64,
        before_chunk: Option<u64>,
        budget: PageBudget,
    ) -> Result<ContentPage, Error> {
        let view = self.checked(&view)?;
        let source = self
            .source
            .borrow()
            .clone()
            .filter(|source| source.reference.message == message)
            .ok_or(Error::History(HistoryError::MissingSource))?;
        self.client
            .read_content_before(view, source, before_chunk, budget)
            .await
            .map_err(Error::Transport)?
            .map_err(Error::History)
    }
}
