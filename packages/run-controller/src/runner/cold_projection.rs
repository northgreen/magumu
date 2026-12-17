//! Measure the initial cold projection in the selected model's Run scope.
use crate::model_bridge::paged_count::{
    MAX_PAGE_BYTES, MAX_PAGED_COUNT_MESSAGES, PagedCountOutcome, publish_source,
};
use crate::{
    Application, ComputeError, Error, Message, RecoveryError, RecoveryState,
    Result, Session,
};
use composition_compat::portable::CallContext;
use magumu_context::window::SourceSegment;
use magumu_context::{FrozenProjectionScan, ProjectionDegradation};
use magumu_session_api::components::history_access::{Client, ReadView};
use magumu_session_api::history::{
    HistoryError, MAX_MESSAGE_BATCH_BYTES, MAX_MESSAGE_BATCH_ITEMS, PageBudget,
};
use magumu_session_api::source_work::{OwnedSourceCover, OwnedSourceSegment};
use std::collections::VecDeque;
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

pub(in crate::runner) fn eligible(session: &Session) -> bool {
    let recovery = &session.recovery;
    recovery.materialized.is_none()
        && recovery.operations.is_empty()
        && recovery.deleted_sources.is_empty()
        && recovery.restored.is_empty()
        && recovery.compartments.is_empty()
        && session.summaries.is_empty()
}

/// Result of measuring the undegraded input before folding.
#[derive(Debug)]
pub(in crate::runner) enum Decision {
    Unsupported,
    RequiresFinalFold { tokens: u64, budget: usize },
}

pub(in crate::runner) struct Probe<'a> {
    pub application: &'a Application,
    pub agent: crate::Id,
    pub cover: &'a OwnedSourceCover,
    pub prepared: &'a crate::runner::Prepared,
    pub cancel: &'a CancellationToken,
}

type Pull = oneshot::Sender<Result<Option<Vec<Message>>>>;

impl Probe<'_> {
    pub async fn measure(&self) -> Result<Decision> {
        use magumu_context::{ContextBuilderExt, PromptInstructionsExt};
        self.check_cancel()?;
        let parent = composition_compat::active_context().ok_or_else(|| {
            Error::Protocol("冷投影计数需要受管 Run 作用域".into())
        })?;
        let application = self.application;
        let prepared = self.prepared;
        let budget = prepared.builder.budget()?;
        let mut header = prepared.request.clone();
        header.messages.clear();
        header.tools = magumu_tools_provider::object::project(&header.tools);
        let mut prompt = prepared.system.clone();
        if let Some(runtime) = prompt.runtime.as_mut() {
            runtime.tools =
                header.tools.iter().map(|tool| tool.name.clone()).collect();
        }
        let system = prompt.assemble();
        let live = prompt.render_runtime(&prepared.live);
        let wire_header = crate::model_bridge::dto::request(&header)?;
        let scope = application
            .scope_in(&parent, "context.cold_projection", vec![])
            .await
            .map_err(managed)?;
        let result = async {
            let owner = scope.context();
            let context = CallContext::local(
                owner.clone(),
                owner.clone(),
                application.executor(),
            );
            let (pull, mut pulls) = mpsc::channel::<Pull>(1);
            let source =
                publish_source(&context, self.cancel.clone(), move |cancel| {
                    let pull = pull.clone();
                    Box::pin(async move {
                        if cancel.is_cancelled() {
                            return Err(Error::Cancelled);
                        }
                        let (reply, page) = oneshot::channel();
                        pull.send(reply)
                            .await
                            .map_err(|_| Error::Interrupted)?;
                        page.await.map_err(|_| Error::Interrupted)?
                    })
                })
                .map_err(managed)?;
            let (done, completion) = oneshot::channel();
            let count = async {
                let result = composition_compat::in_context(
                    owner,
                    crate::components::model::count_paged(
                        application,
                        &prepared.model_name,
                        wire_header,
                        source,
                    ),
                )
                .await;
                drop(done);
                result
            };
            let serve = self.serve(
                &mut pulls,
                completion,
                &system,
                &live,
                &header.tools,
            );
            let (count, served) = tokio::join!(count, serve);
            self.check_cancel()?;
            let complete = served?;
            match count? {
                PagedCountOutcome::Unsupported => Ok(Decision::Unsupported),
                PagedCountOutcome::Counted(tokens) if complete => {
                    Ok(Decision::RequiresFinalFold { tokens, budget })
                }
                PagedCountOutcome::Counted(_) => Err(Error::Protocol(
                    "分页计数在冻结投影 EOF 之前结束".into(),
                )),
            }
        }
        .await;
        let cleanup = scope.close().await.map_err(managed);
        result.and_then(|decision| cleanup.map(|()| decision))
    }

    async fn serve(
        &self,
        pulls: &mut mpsc::Receiver<Pull>,
        mut completion: oneshot::Receiver<()>,
        system: &str,
        live: &str,
        tools: &[crate::ToolSpec],
    ) -> Result<bool> {
        let Some(first) = next_pull(pulls, &mut completion).await else {
            return Ok(false);
        };
        let mut current = Some(first);
        let result = self
            .stream(pulls, &mut completion, &mut current, system, live, tools)
            .await;
        if let (Err(error), Some(reply)) = (&result, current) {
            let _ = reply.send(Err(error.clone()));
        }
        pulls.close();
        while let Ok(reply) = pulls.try_recv() {
            let _ = reply.send(Err(Error::Interrupted));
        }
        result
    }

    async fn stream(
        &self,
        pulls: &mut mpsc::Receiver<Pull>,
        completion: &mut oneshot::Receiver<()>,
        current: &mut Option<Pull>,
        system: &str,
        live: &str,
        tools: &[crate::ToolSpec],
    ) -> Result<bool> {
        let cover = self.cover;
        let client = Client::new(self.application.clone());
        let view = client.latest(self.agent).await?.map_err(history_error)?;
        self.check_view(&view)?;
        let recovery = RecoveryState {
            project: crate::ProjectIdentity {
                id: cover.project.clone(),
            },
            tool_selection: self.prepared.selection.clone(),
            materialization_epoch: cover.epoch,
            ..RecoveryState::default()
        };
        let max_bytes = MAX_MESSAGE_BATCH_BYTES
            .min(self.application.compute().max_payload_bytes());
        let mut scan = FrozenProjectionScan::new(
            cover.session,
            &recovery,
            &[],
            cover.end,
            tools,
        )?;
        let mut ordinal = 0;
        while ordinal < cover.end {
            let page = self.read(&client, &view, ordinal, max_bytes).await?;
            scan.push_page(segment(&page))?;
            ordinal += page.messages.len();
        }
        let plan = scan.finish()?;
        let scanned = plan.source();
        if scanned.source_digest != cover.source_digest
            || scanned.visibility_digest != cover.visibility_digest
            || scanned.summaries_digest != cover.summaries_digest
        {
            return Err(Error::Recovery(RecoveryError::SourceChanged));
        }
        client.recheck(&view.grant, Vec::new()).await?;
        self.check_cancel()?;
        if !deliver(current, Some(plan.probe_prefix(system, live))) {
            return Ok(false);
        }
        let mut pass = Some(plan.pass(ProjectionDegradation::default()));
        ordinal = 0;
        let mut pending = VecDeque::new();
        let mut sources = Vec::new();
        let mut call_owner = None;
        while let Some(reply) = next_pull(pulls, completion).await {
            *current = Some(reply);
            self.check_cancel()?;
            while pending.is_empty() {
                sources.clear();
                sources.extend(call_owner.iter().cloned());
                let projected = if ordinal < cover.end {
                    let page =
                        self.read(&client, &view, ordinal, max_bytes).await?;
                    let projected =
                        pass.as_mut().unwrap().push_page(segment(&page))?;
                    ordinal += page.messages.len();
                    for (source, message) in
                        page.sources.iter().zip(&page.messages)
                    {
                        if message.role != "tool" {
                            call_owner = (!message.calls.is_empty())
                                .then(|| source.clone());
                        }
                    }
                    sources.extend(page.sources);
                    projected
                } else if let Some(pass) = pass.take() {
                    pass.finish()?
                } else {
                    break;
                };
                pending.extend(projected.into_iter().map(|entry| {
                    let mut message = entry.message;
                    if let Some(domain) = self.prepared.replay_domain.as_deref() {
                        crate::model_selection::failover::discard_foreign_replay(
                            std::slice::from_mut(&mut message), domain,
                        );
                    }
                    message
                }));
            }
            // A buffered batch can outlive visibility of any of its sources.
            // Derived receipts can also depend on the preceding page's owner.
            client.recheck(&view.grant, sources.clone()).await?;
            self.check_cancel()?;
            if pending.is_empty() {
                return Ok(deliver(current, None));
            }
            if !deliver(current, Some(count_page(&mut pending)?)) {
                return Ok(false);
            }
        }
        Ok(false)
    }

    async fn read(
        &self,
        client: &Client,
        view: &ReadView,
        ordinal: usize,
        max_bytes: usize,
    ) -> Result<OwnedSourceSegment> {
        self.check_cancel()?;
        let result = client
            .read_messages(
                view,
                ordinal,
                PageBudget {
                    items: (self.cover.end - ordinal)
                        .min(MAX_MESSAGE_BATCH_ITEMS),
                    bytes: max_bytes,
                },
            )
            .await;
        self.check_cancel()?;
        result?.map_err(history_error)
    }

    fn check_view(&self, view: &ReadView) -> Result<()> {
        let grant = &view.grant;
        if grant.agent != self.agent
            || grant.session != self.cover.session
            || grant.project != self.cover.project
            || grant.context_revision != self.cover.context_revision
            || grant.policy_revision != self.prepared.policy_revision
        {
            return Err(Error::Recovery(RecoveryError::SourceChanged));
        }
        self.check_cancel()
    }

    fn check_cancel(&self) -> Result<()> {
        if self.cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        Ok(())
    }
}

async fn next_pull(
    pulls: &mut mpsc::Receiver<Pull>,
    completion: &mut oneshot::Receiver<()>,
) -> Option<Pull> {
    tokio::select! {
        biased;
        _ = completion => None,
        pull = pulls.recv() => pull,
    }
}

fn deliver(current: &mut Option<Pull>, page: Option<Vec<Message>>) -> bool {
    current
        .take()
        .is_some_and(|reply| reply.send(Ok(page)).is_ok())
}

fn segment(page: &OwnedSourceSegment) -> SourceSegment<'_> {
    SourceSegment {
        start: page.start,
        sources: &page.sources,
        messages: &page.messages,
    }
}

fn count_page(pending: &mut VecDeque<Message>) -> Result<Vec<Message>> {
    let mut bytes = std::mem::size_of::<Vec<Message>>();
    let mut count = 0;
    for message in pending.iter().take(MAX_PAGED_COUNT_MESSAGES) {
        bytes = bytes.saturating_add(crate::compute_payload::capacity(message));
        if bytes > MAX_PAGE_BYTES {
            break;
        }
        count += 1;
    }
    if count == 0 {
        return Err(payload_too_large());
    }
    let mut page = Vec::with_capacity(count);
    page.extend(pending.drain(..count));
    Ok(page)
}

pub(in crate::runner) fn payload_too_large() -> Error {
    Error::Compute(ComputeError::PayloadTooLarge)
}

fn history_error(error: HistoryError) -> Error {
    match error {
        HistoryError::MissingSource => {
            Error::Recovery(RecoveryError::MissingSource)
        }
        HistoryError::SourceDeleted => {
            Error::Recovery(RecoveryError::SourceDeleted)
        }
        HistoryError::NotDurable => Error::Recovery(RecoveryError::NotDurable),
        HistoryError::InvalidCursor => {
            Error::Recovery(RecoveryError::SourceChanged)
        }
        HistoryError::BudgetExceeded => payload_too_large(),
        error => Error::Protocol(format!("冷投影历史读取失败：{error}")),
    }
}

fn managed(error: composition_compat::Error) -> Error {
    Error::Protocol(format!("冷投影计数作用域失败：{error}"))
}
