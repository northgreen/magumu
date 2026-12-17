//! 一次Run的执行者：读取不可变输入，经组件调用能力，再将事实交回Coordinator
//!
//! Worker不直接修改业务状态；上下文提交检查revision，工具执行检查实时授权与lease。
//! 取消后仍须收尾已接受的调用，不能因丢弃future而假定外部副作用没有发生
use super::engine::SummaryCandidateInput;
use super::{Prepared, Worker, WorkerEvent};
use crate::components::context::{compress, retry_task_model};
use crate::components::policy::Decision as Authorization;
use crate::coordinator::Input;
use crate::*;
use projection_input::PreparedProjection;
use serde_json::{Value, json};
use std::{future::Future, time::Duration};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;
#[path = "worker_projection.rs"]
pub(in crate::runner) mod projection_input;

pub(super) fn summary_candidate_projection(
    prepared: &Prepared,
    candidate: SummaryCandidateInput,
    summary: &Summary,
) -> PreparedProjection {
    use crate::components::context::{Projection, WindowProjection};
    let tools = magumu_tools_provider::object::project(&prepared.request.tools);
    let mut system = prepared.system.clone();
    if let Some(runtime) = system.runtime.as_mut() {
        runtime.tools = tools.iter().map(|tool| tool.name.clone()).collect();
    }
    match candidate {
        SummaryCandidateInput::Window(window) => {
            let (work, fold) = *window;
            PreparedProjection::Window(Box::new(WindowProjection {
                role: Some(prepared.role.clone()),
                workspace: prepared.workspace.clone(),
                work,
                cold_fold: Some(fold),
                replay_domain: prepared.replay_domain.clone(),
                builder: prepared.builder.clone(),
                system,
                live: prepared.live.clone(),
                tools,
                model: prepared.model_name.clone(),
            }))
        }
        SummaryCandidateInput::Full(mut session) => {
            session.summaries.push(summary.clone());
            PreparedProjection::Full(Box::new(Projection {
                role: Some(prepared.role.clone()),
                workspace: prepared.workspace.clone(),
                session: *session,
                builder: prepared.builder.clone(),
                system,
                live: prepared.live.clone(),
                tools,
                model: prepared.model_name.clone(),
            }))
        }
    }
}

/// 计数与物化仅消费当前连接域的派生快照，原始会话交由 Journal 保留。
fn projection_session(session: &Session, domain: Option<&str>) -> Session {
    let mut session = session.clone();
    let Some(domain) = domain else {
        return session;
    };
    use crate::model_selection::failover::discard_foreign_replay;
    discard_foreign_replay(&mut session.messages, domain);
    if let Some(cached) = session.recovery.materialized.as_mut() {
        discard_foreign_replay(
            std::slice::from_mut(&mut cached.system),
            domain,
        );
        for message in cached
            .entries
            .iter_mut()
            .filter_map(|entry| entry.projected.as_mut())
        {
            discard_foreign_replay(std::slice::from_mut(message), domain);
        }
    }
    session
}

#[path = "kernel_adapter/mod.rs"]
pub(crate) mod kernel_adapter;

#[path = "tool_timing.rs"]
pub(super) mod tool_timing;

/// 准备阶段冻结声明；已接受的受管异步操作由执行阶段负责排空。
enum PreparedTool {
    Execute(ToolSpec),
    Deferred(Authorization),
}

/// 等待一个摘要候选；超时只取消该候选并等待其清理，父取消仍向上传播。
async fn await_candidate<T>(
    work: impl std::future::Future<Output = Result<T>>,
    cancel: &tokio_util::sync::CancellationToken,
    candidate_cancel: &tokio_util::sync::CancellationToken,
    timeout: Option<Duration>,
) -> Result<T> {
    tokio::pin!(work);
    let deadline = async {
        match timeout {
            Some(limit) => tokio::time::sleep(limit).await,
            None => std::future::pending::<()>().await,
        }
    };
    let completed = tokio::select! {
        biased;
        _ = cancel.cancelled() => None,
        result = &mut work => Some(result),
        _ = deadline => None,
    };
    if let Some(result) = completed {
        return result;
    }
    // 超时或父取消都要等待已接受调用真实排空，不能只丢弃future。
    candidate_cancel.cancel();
    let late = work.await;
    if cancel.is_cancelled() {
        return Err(Error::Cancelled);
    }
    match late {
        Ok(value) => Ok(value),
        Err(error)
            if !matches!(error, Error::Cancelled)
                && !retry_task_model(&error) =>
        {
            Err(error)
        }
        Err(_) => {
            let timeout = timeout.expect("only a finite deadline can expire");
            tracing::warn!(
                event = "compression_attempt_timeout",
                timeout_ms = timeout.as_millis(),
                "摘要候选超时"
            );
            Err(Error::Model(format!(
                "上下文压缩超过{}毫秒",
                timeout.as_millis()
            )))
        }
    }
}
impl Worker {
    fn audit(
        &self,
        prepared: &Prepared,
    ) -> Result<crate::network_audit::Correlation> {
        let project = match prepared.cold_view() {
            Some((view, _)) => &view.project,
            None => &prepared.recovery()?.project.id,
        };
        let mut source = crate::network_audit::Correlation::project(project);
        source.agent = Some(self.agent.id);
        source.task = matches!(self.subject, ExecutionSubject::Task(_))
            .then_some(self.task);
        source.subject = Some(self.subject);
        source.run = Some(self.run);
        source.session = Some(prepared.session_id()?);
        Ok(source)
    }
    pub(crate) async fn send(&self, event: WorkerEvent) -> Result<()> {
        self.client
            .tx
            .send(Input::Worker(event))
            .await
            .map_err(|_| Error::Interrupted)
    }
    async fn prepare(&self) -> Result<Prepared> {
        self.prepare_model(None).await
    }
    async fn prepare_model(&self, model: Option<&str>) -> Result<Prepared> {
        self.prepare_model_with_thinking(model, None).await
    }
    async fn prepare_model_with_thinking(
        &self,
        model: Option<&str>,
        thinking: Option<Option<magumu_knowledge::Thinking>>,
    ) -> Result<Prepared> {
        self.tools.ready().await?;
        for _ in 0..3 {
            match self.prepare_once(model, thinking.clone()).await {
                Err(Error::Conflict { .. }) => continue,
                result => return result,
            }
        }
        Err(Error::Protocol("上下文在准备期间持续变化".into()))
    }
    async fn prepare_once(
        &self,
        model: Option<&str>,
        thinking: Option<Option<magumu_knowledge::Thinking>>,
    ) -> Result<Prepared> {
        crate::capability::service::snapshot(&self.client.application())
            .await?;
        let catalog =
            crate::components::catalog::snapshot(&self.client.application())
                .await?;
        let (tx, rx) = oneshot::channel();
        self.send(WorkerEvent::Prepare {
            run: self.run,
            lease: self.lease,
            model: model.map(str::to_owned),
            thinking,
            catalog,
            reply: tx,
        })
        .await?;
        let mut prepared = rx.await.map_err(|_| Error::Interrupted)??;
        if self.cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        if prepared.cold_view().is_some() {
            return self.prepare_cold_projection(prepared).await;
        }
        self.recheck_archived_summary(&mut prepared).await?;
        let (mut prepared, input) = projection_input::prepare(
            self.client.application().compute(),
            prepared,
        )
        .await?;
        let projected =
            match projection_input::project(&self.client.application(), input)
                .await
            {
                Ok(value) => value,
                Err(Error::ContextBudgetExceeded)
                    if prepared.window.is_some()
                        && prepared.cold_fold.is_none() =>
                {
                    // TODO(source-window-rebuild)：超限窗口沿分段重建重新准备。
                    return Err(Error::ContextBudgetExceeded);
                }
                Err(Error::ContextBudgetExceeded) => {
                    crate::components::context::Projected {
                        materialization: None,
                        messages: vec![Message::text(
                            "system",
                            prepared.system.assemble(),
                        )],
                        tokens: prepared.builder.limit,
                        instructions: None,
                    }
                }
                Err(error) => return Err(error),
            };
        let messages = projected.messages;
        let tokens = projected.tokens;
        let materialized = projected.materialization.is_some();
        let runtime = projected
            .materialization
            .as_ref()
            .and_then(|view| view.runtime_position());
        let compression_opportunity =
            projected.materialization.as_ref().is_none_or(|view| {
                view.reason != crate::MaterializationReason::PrefixReplay
            });
        prepared.instructions = projected.instructions;
        crate::capability::service::snapshot(&self.client.application())
            .await?;
        let catalog =
            crate::components::catalog::snapshot(&self.client.application())
                .await?;
        let (tx, rx) = oneshot::channel();
        let commit = {
            WorkerEvent::ContextBuilt {
                catalog,
                tools: prepared.request.tools.clone(),
                selection: prepared.selection.clone(),
                materialization_epoch: prepared
                    .recovery()?
                    .materialization_epoch,
                run: self.run,
                revision: prepared.context_revision()?,
                binding_revision: prepared.binding_revision,
                policy_revision: prepared.policy_revision,
                prompt: messages[0].content.clone(),
                tokens,
                knowledge_visible: projection_input::visible_entries(
                    &prepared, &messages,
                )?,
                materialization: projected.materialization.map(Box::new),
                reply: tx,
            }
        };
        let commit = match prepared.window.as_ref() {
            Some(window) => WorkerEvent::WindowContextBuilt {
                publication: window.publication(),
                cold: prepared.cold_fold.is_some(),
                event: Box::new(commit),
            },
            None => commit,
        };
        if self.cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        self.send(commit).await?;
        rx.await.map_err(|_| Error::Interrupted)??;
        {
            prepared.request.messages = messages;
            if let Some(domain) = &prepared.replay_domain {
                crate::model_selection::failover::discard_foreign_replay(
                    &mut prepared.request.messages,
                    domain,
                );
            }
        };
        // 状态可能位于历史中，使用物化器保存的结构位置。
        prepared = projection_input::attribute_usage(
            self.client.application().compute(),
            prepared,
            tokens,
            materialized,
            runtime,
            self.run,
        )
        .await?;
        let budget = prepared.builder.budget()?;
        prepared.over_budget = tokens > budget;
        prepared.compress =
            crate::components::automatic_compression::should_compress(
                &self.client.application(),
                self.compression_context.as_ref(),
                tokens,
                budget,
                compression_opportunity,
            )
            .await?;
        Ok(prepared)
    }
    async fn recheck_archived_summary(
        &self,
        prepared: &mut Prepared,
    ) -> Result<()> {
        use magumu_session_api::components::history_access::Client;
        use magumu_session_api::history_access::HistoryReadGrant;

        let Some(frozen) = &mut prepared.frozen else {
            return Ok(());
        };
        let slots = std::mem::take(&mut frozen.confirmed_summary_slots);
        if slots.is_empty() {
            return Ok(());
        }
        let project = frozen.project.clone();
        let history = Client::new(self.client.application());
        let grant = HistoryReadGrant {
            agent: self.agent.id,
            session: prepared.session_id()?,
            project,
            context_revision: prepared.context_revision()?,
            policy_revision: prepared.policy_revision,
        };
        for batch in slots.chunks(256) {
            if self.cancel.is_cancelled() {
                return Err(Error::Cancelled);
            }
            history
                .recheck(
                    &grant,
                    batch.iter().map(|slot| slot.entry().clone()).collect(),
                )
                .await?;
        }
        Ok(())
    }

    async fn prepare_cold_projection(
        &self,
        mut prepared: Prepared,
    ) -> Result<Prepared> {
        use super::engine::cold_projection::{
            Decision, Probe, payload_too_large,
        };

        let application = self.client.application();
        let (view, cover) =
            prepared.cold_view().ok_or_else(payload_too_large)?;
        let cancel = self.cancel.child_token();
        let probe = Probe {
            application: &application,
            agent: self.agent.id,
            cover,
            prepared: &prepared,
            cancel: &cancel,
        };
        let decision = self.drain_on_stop(probe.measure(), &cancel).await?;
        let Decision::RequiresFinalFold { tokens, budget } = decision else {
            return Err(payload_too_large());
        };
        let tokens = usize::try_from(tokens).unwrap_or(usize::MAX);
        let compress = !view.range.is_empty()
            && crate::components::automatic_compression::should_compress(
                &application,
                self.compression_context.as_ref(),
                tokens,
                budget,
                true,
            )
            .await?;
        if !compress {
            return Err(if tokens > budget {
                Error::ContextBudgetExceeded
            } else {
                payload_too_large()
            });
        }
        crate::capability::service::snapshot(&application).await?;
        let catalog =
            crate::components::catalog::snapshot(&application).await?;
        let (reply, confirmed) = oneshot::channel();
        self.send(WorkerEvent::CheckColdProjection {
            run: self.run,
            lease: self.lease,
            cover: Box::new(cover.clone()),
            binding_revision: prepared.binding_revision,
            policy_revision: prepared.policy_revision,
            tools: prepared.request.tools.clone(),
            selection: prepared.selection.clone(),
            catalog,
            reply,
        })
        .await?;
        confirmed.await.map_err(|_| Error::Interrupted)??;
        // The probe only measured input. Generation requires a new preparation
        // after the summary is confirmed, including when compression fails.
        prepared.over_budget = true;
        prepared.compress = true;
        Ok(prepared)
    }

    async fn drain_on_stop<T>(
        &self,
        work: impl Future<Output = Result<T>>,
        cancel: &CancellationToken,
    ) -> Result<T> {
        tokio::pin!(work);
        tokio::select! {
            biased;
            _ = self.stop.cancelled() => {
                cancel.cancel();
                let _ = work.await;
                Err(Error::Cancelled)
            }
            result = &mut work => result,
        }
    }

    pub async fn execute(self) {
        let client = self.client.clone();
        let run = self.run;
        let temporary =
            matches!(self.subject, crate::ExecutionSubject::Subagent(_))
                .then_some(self.agent.id);
        let result = self.execute_scoped().await;
        if let Some(agent) = temporary {
            client.release_execution_domain(agent);
        }
        let _ = client
            .tx
            .send(Input::Worker(WorkerEvent::Done { run, result }))
            .await;
    }
    /// 一次性入口防止依赖重新激活导致请求重放；Scope包住本次Run的全部派生资源
    async fn execute_scoped(self) -> Result<()> {
        let application = self.client.application();
        let cleanup_client = self.client.clone();
        let run = self.run;
        let scope_name = format!("run:{}:task:{}", self.run, self.task);
        // The Run inherits its Agent's view and is drained with its owner.
        let scope = match &self.compression_context {
            Some(owner) => {
                application.scope_in(owner, scope_name, vec![]).await
            }
            None => application.scope(scope_name, vec![]).await,
        }
        .map_err(|error| Error::Protocol(error.to_string()))?;
        // 执行入口是一次性能力，不放在会被依赖变化重新激活的组件工厂中
        let worker = std::rc::Rc::new(std::cell::RefCell::new(Some(self)));
        let endpoint = application
            .executor()
            .endpoint(move |_, _| {
                let worker = worker.borrow_mut().take();
                Box::pin(async move {
                    let result = match worker {
                        Some(worker) => crate::resources::run(&worker).await,
                        None => Err(Error::Protocol(
                            "Run执行入口已消费，不能重放".into(),
                        )),
                    };
                    Ok(composition_compat::Effect::read(
                        composition_compat::ComponentValue::into_value(result)?,
                    ))
                })
            })
            .map_err(|error| Error::Protocol(error.to_string()))?;
        let result = async {
            let output = scope
                .context()
                .invoke(endpoint, composition_compat::Value::Null)
                .await
                .map_err(|error| Error::Protocol(error.to_string()))?;
            <Result<()> as composition_compat::ComponentValue>::from_value(
                output,
            )
            .map_err(|error| Error::Protocol(error.to_string()))?
        }
        .await;
        let cleanup = scope
            .close()
            .await
            .map_err(|error| Error::Protocol(error.to_string()));
        if let Err(error) = &cleanup {
            let _ = cleanup_client
                .tx
                .send(Input::Worker(WorkerEvent::CleanupFailed {
                    run,
                    error: error.clone(),
                }))
                .await;
        }
        cleanup.and(result)
    }
    /// 单个候选的取消只结束本次摘要调用，不取消整个Run或后续候选。
    async fn compress_candidate(
        &self,
        input: crate::components::context::Compression,
        cancel: tokio_util::sync::CancellationToken,
        timeout: Option<Duration>,
    ) -> Result<Option<Summary>> {
        let candidate_cancel = cancel.child_token();
        let application = self.client.application();
        let work = compress(&application, input, candidate_cancel.clone());
        await_candidate(work, &cancel, &candidate_cancel, timeout).await
    }
    async fn compress_routed(
        &self,
        prepared: &Prepared,
        cancel: tokio_util::sync::CancellationToken,
    ) -> Result<Option<Summary>> {
        if let Some(frozen) = &prepared.frozen {
            return self.compress_durable(prepared, frozen, cancel).await;
        }
        let mut first_error = None;
        for (model, builder, output_limit) in &prepared.summary_models {
            let input = crate::components::context::Compression {
                audit: Some(self.audit(prepared)?),
                thinking: prepared.summary_thinking.clone(),
                output_limit: *output_limit,
                session: prepared.full_session()?.clone(),
                builder: builder.clone(),
                model: model.clone(),
            };
            match self
                .compress_candidate(
                    input,
                    cancel.clone(),
                    prepared.compression_timeout,
                )
                .await
            {
                Ok(value) => return Ok(value),
                Err(error) if retry_task_model(&error) => {
                    first_error.get_or_insert(error);
                }
                Err(error) => return Err(error),
            }
        }
        let no_model = || Error::Configuration("summary模型候选为空".into());
        Err(first_error.unwrap_or_else(no_model))
    }
    async fn compress_durable(
        &self,
        prepared: &Prepared,
        frozen: &super::engine::FrozenSummaryView,
        cancel: tokio_util::sync::CancellationToken,
    ) -> Result<Option<Summary>> {
        use magumu_context::{FrozenSummaryInput, FrozenSummaryLimits};
        use magumu_session_api::components::history_access::Client;

        if frozen.range.is_empty() {
            return Ok(None);
        }
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let application = self.client.application();
        let client = Client::new(application.clone());
        let view = client.latest(self.agent.id).await?.map_err(|error| {
            Error::Protocol(format!("无法打开冻结摘要视图：{error}"))
        })?;
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let binding = prepared.summary_binding(self.lease)?;
        if view.grant.session != binding.session
            || view.grant.project != frozen.project
            || view.grant.context_revision != binding.revision
            || view.grant.policy_revision != binding.policy_revision
        {
            return Err(Error::Recovery(RecoveryError::SourceChanged));
        }
        let source = super::frozen_summary_source::HistorySummarySource::new(
            client,
            view,
            frozen.final_interrupted.then_some(frozen.range.end),
        );
        // A group, a rendered request and the accumulated summary each have
        // separate bounds; the model's token budget still applies.
        let bytes = application.compute().max_payload_bytes();
        let limits = FrozenSummaryLimits {
            read_bytes: bytes,
            input_bytes: bytes,
            // Publication allows at most 64 KiB. Keep room for a merge
            // request to carry the accumulated notes and another fragment.
            summary_bytes: 65_536.min(bytes.saturating_sub(512) / 2),
        };
        let audit = self.audit(prepared)?;
        let mut first_error = None;
        for (name, builder, output_limit) in &prepared.summary_models {
            let candidate_cancel = cancel.child_token();
            let model = crate::components::context::task_model(
                &application,
                name,
                prepared.summary_thinking.clone(),
                Some(audit.clone()),
            );
            let work = crate::context::compress_frozen(
                FrozenSummaryInput {
                    session: binding.session,
                    project: &frozen.project,
                    absolute_total: frozen.absolute_total,
                    range: frozen.range.clone(),
                    builder,
                    output_limit: *output_limit,
                    limits,
                },
                &source,
                model,
                candidate_cancel.clone(),
            );
            match await_candidate(
                work,
                &cancel,
                &candidate_cancel,
                prepared.compression_timeout,
            )
            .await
            {
                Ok(value) => return Ok(value),
                Err(error) if retry_task_model(&error) => {
                    first_error.get_or_insert(error);
                }
                Err(error) => return Err(error),
            }
        }
        Err(first_error.unwrap_or_else(|| {
            Error::Configuration("summary模型候选为空".into())
        }))
    }

    async fn request(&self, prepared: Prepared) -> Result<Prepared> {
        if !prepared.compress {
            return if prepared.over_budget {
                Err(Error::ContextBudgetExceeded)
            } else {
                Ok(prepared)
            };
        }
        tracing::info!(
            event = "compression_started",
            session = prepared.session_id()?,
            context_revision = prepared.context_revision()?,
            over_budget = prepared.over_budget,
            "开始压缩上下文"
        );
        self.send(WorkerEvent::Phase {
            run: self.run,
            state: RunState::Compressing,
        })
        .await?;
        let compression_cancel = self.cancel.child_token();
        let summary = self
            .drain_on_stop(
                self.compress_routed(&prepared, compression_cancel.clone()),
                &compression_cancel,
            )
            .await;
        let summary = match summary {
            Ok(summary) => summary,
            Err(Error::Cancelled) => return Err(Error::Cancelled),
            Err(error @ Error::TaskBudgetExceeded(_)) => return Err(error),
            Err(error) => {
                tracing::warn!(
                    event = "compression_failed",
                    error_kind = error.kind(),
                    fallback_allowed = !prepared.over_budget,
                    "压缩失败"
                );
                return self.compression_failed(prepared, error).await;
            }
        };
        let Some(summary) = summary else {
            if prepared.over_budget {
                return Err(Error::ContextBudgetExceeded);
            }
            self.resume_generation().await?;
            return Ok(prepared);
        };
        let candidate =
            match self.summary_candidate_base(&prepared, &summary).await {
                Ok(candidate) => candidate,
                Err(error) => {
                    return self.compression_failed(prepared, error).await;
                }
            };
        let input =
            summary_candidate_projection(&prepared, candidate, &summary);
        if let Err(error) =
            projection_input::project(&self.client.application(), input).await
        {
            tracing::warn!(
                event = "compression_candidate_rejected",
                error_kind = error.kind(),
                fallback_allowed = !prepared.over_budget,
                "压缩候选未通过预算检查"
            );
            return self.compression_failed(prepared, error).await;
        }
        let (reply, confirmed) = oneshot::channel();
        self.send(WorkerEvent::Summary {
            run: self.run,
            binding: prepared.summary_binding(self.lease)?,
            summary: Box::new(summary),
            reply,
        })
        .await?;
        confirmed.await.map_err(|_| Error::Interrupted)??;
        if self.cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        tracing::info!(
            event = "compression_completed",
            session = prepared.session_id()?,
            "压缩候选已提交"
        );
        self.resume_generation().await?;
        let mut prepared = prepared;
        let model = std::mem::take(&mut prepared.model_name);
        // Release the old projection before acquiring the new context.
        let thinking = prepared.request.thinking.clone();
        drop(prepared);
        let next = self.prepare_frozen_model(&model, thinking).await?;
        if next.over_budget {
            return Err(Error::ContextBudgetExceeded);
        }
        Ok(next)
    }
    async fn summary_candidate_base(
        &self,
        prepared: &Prepared,
        summary: &Summary,
    ) -> Result<SummaryCandidateInput> {
        let previous_epoch = match prepared.cold_view() {
            Some((_, cover)) => cover.epoch,
            None => match prepared.window.as_ref() {
                Some(window) if prepared.cold_fold.is_some() => window.epoch,
                _ => return prepared.full_summary_candidate(summary),
            },
        };
        let (reply, confirmed) = oneshot::channel();
        self.send(WorkerEvent::SummaryCandidateBase {
            run: self.run,
            binding: prepared.summary_binding(self.lease)?,
            previous_epoch,
            summary: Box::new(summary.clone()),
            reply,
        })
        .await?;
        confirmed.await.map_err(|_| Error::Interrupted)?
    }

    async fn compression_failed(
        &self,
        prepared: Prepared,
        error: Error,
    ) -> Result<Prepared> {
        self.send(WorkerEvent::SummaryFailed {
            error: error.clone(),
        })
        .await?;
        if prepared.over_budget {
            return Err(error);
        }
        self.resume_generation().await?;
        Ok(prepared)
    }

    async fn resume_generation(&self) -> Result<()> {
        self.send(WorkerEvent::Phase {
            run: self.run,
            state: RunState::Generating,
        })
        .await
    }

    pub(crate) async fn loop_run(&self) -> Result<()> {
        if self.agent.backend.is_some() {
            return super::external::run(self).await;
        }
        kernel_adapter::run(std::rc::Rc::new(self.clone())).await
    }
    async fn admit_tool(&self) -> Result<()> {
        let (reply, receiver) = oneshot::channel();
        self.send(WorkerEvent::AdmitTool {
            run: self.run,
            reply,
        })
        .await?;
        receiver.await.map_err(|_| Error::Interrupted)?
    }
    async fn prepare_frozen_model(
        &self,
        target: &str,
        thinking: Option<magumu_knowledge::Thinking>,
    ) -> Result<Prepared> {
        self.prepare_model_with_thinking(Some(target), Some(thinking))
            .await
    }

    async fn record_request(
        &self,
        prepared: &Prepared,
        parent_request: Option<usize>,
    ) -> Result<()> {
        self.send(WorkerEvent::Request {
            run: self.run,
            record: Box::new(RequestRecord {
                thinking: prepared.request.thinking.clone(),
                parent_request,
                failure: None,
                selection: prepared.selection.clone(),
                context_usage: prepared.context_usage.clone(),
                usage: None,
                instructions: prepared.instructions.clone(),
                finish: None,
                model: prepared.model_name.clone(),
                system_prompt: prepared.request.messages[0].content.clone(),
                tools: prepared.request.tools.clone().into(),
                context_revision: prepared.context_revision()?,
                runtime_context: crate::runtime_context_message(&prepared.live)
                    .content,
            }),
        })
        .await
    }
    /// 请求登记与插话接受在Actor串行排序；回执等待原持久确认。
    async fn request_control(
        &self,
        make: impl FnOnce(
            oneshot::Sender<Result<bool>>,
        ) -> crate::request_control::Operation,
    ) -> Result<bool> {
        let (reply, receiver) = oneshot::channel();
        self.send(WorkerEvent::RequestControl {
            run: self.run,
            operation: make(reply),
        })
        .await?;
        receiver.await.map_err(|_| Error::Interrupted)?
    }
    async fn record_result(
        &self,
        call: ToolCall,
        result: Result<crate::ToolOutput>,
        timing: &tool_timing::Timing,
    ) -> Result<()> {
        let blocks = result
            .as_ref()
            .map(|output| output.content.clone())
            .unwrap_or_default();
        let result = result.map(|output| output.value);
        timing
            .measure(
                "tool_done_send",
                self.send(WorkerEvent::ToolDone {
                    run: self.run,
                    call: call.clone(),
                    result: result.clone(),
                }),
            )
            .await?;
        let content = timing.measure_sync("result_encoding", || {
            let full = serde_json::to_string(&match &result {
                Ok(v) => json!({"ok":true,"result":v}),
                Err(e) => json!({"ok":false,"error":e}),
            })?;
            let content = if full.len() > 8192 {
                serde_json::to_string(&json!({
                    "ok": result.is_ok(),
                    "truncated": true,
                    "artifact": {"run": self.run, "call": call.id},
                    "preview": full.chars().take(4096).collect::<String>(),
                    "read_with": "history.read",
                }))?
            } else {
                full
            };
            Ok(content)
        })?;
        timing
            .measure(
                "messages_send",
                self.send(WorkerEvent::Messages {
                    run: self.run,
                    messages: vec![Message {
                        blocks,
                        replay: None,
                        recorded_at_ms: None,
                        run: Some(self.run),
                        finish: None,
                        role: "tool".into(),
                        content,
                        calls: vec![],
                        call_id: Some(call.id),
                    }],
                }),
            )
            .await
    }
    async fn authorize(
        &self,
        spec: ToolSpec,
        call: ToolCall,
        approved: bool,
    ) -> Result<Authorization> {
        crate::components::policy::authorize(
            &self.client,
            self.run,
            spec,
            call,
            approved,
        )
        .await
    }
    async fn prepare_tool(
        &self,
        snapshot: &[ToolSpec],
        call: &ToolCall,
    ) -> Result<PreparedTool> {
        if self.cancel.is_cancelled() || self.stop.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let spec = snapshot
            .iter()
            .find(|s| s.name == call.name)
            .ok_or_else(|| {
                crate::permission::PermissionDenied::error(
                    crate::permission::DenialKind::HardBoundary,
                    0,
                )
            })?
            .clone();
        crate::schema::validate(&spec.input, &call.arguments)?;
        let decision = match self
            .authorize(spec.clone(), call.clone(), false)
            .await?
        {
            Authorization::Wait(reply) => {
                let answer = reply.wait(&self.cancel).await?;
                require_approval(answer)?;
                match self.authorize(spec.clone(), call.clone(), true).await? {
                    decision @ (Authorization::Pending(_)
                    | Authorization::Special(_)
                    | Authorization::Allowed) => decision,
                    _ => {
                        return Err(Error::PermissionDenied(
                            "approval no longer authorizes operation".into(),
                        ));
                    }
                }
            }
            decision => decision,
        };
        match decision {
            Authorization::Allowed => Ok(PreparedTool::Execute(spec)),
            decision => Ok(PreparedTool::Deferred(decision)),
        }
    }

    async fn execute_prepared_tool(
        &self,
        prepared: PreparedTool,
        call: ToolCall,
        observer: (
            composition_compat::portable::CallContext,
            composition_compat::portable::ServiceRef<magumu_agent::Events>,
        ),
    ) -> Result<crate::ToolOutput> {
        let spec = match prepared {
            PreparedTool::Execute(spec) => spec,
            PreparedTool::Deferred(Authorization::Pending(reply)) => {
                return prepared_output(reply.wait(&self.cancel).await?)
                    .map(Into::into);
            }
            PreparedTool::Deferred(Authorization::Special(output)) => {
                return Ok(output.into());
            }
            PreparedTool::Deferred(Authorization::Question(reply)) => {
                return question_output(reply.wait(&self.cancel).await?)
                    .map(Into::into);
            }
            PreparedTool::Deferred(_) => {
                return Err(Error::Protocol("工具准备留下未决授权".into()));
            }
        };
        if self.cancel.is_cancelled() || self.stop.is_cancelled() {
            return Err(Error::Cancelled);
        }
        if matches!(
            spec.name.as_str(),
            "task_complete" | "task_stop" | "task_review"
        ) {
            let action = crate::task_tools::parse_exit(&call)?;
            let state = match &action {
                TaskExit::Complete(_) => "CompletionRecorded",
                TaskExit::Stop { .. } => "StopRecorded",
                TaskExit::Review(_) => "ReviewRecorded",
            };
            let receipt = crate::components::task_completion::complete(
                &self.client.application(),
                self.client.clone(),
                self.agent.id,
                self.task,
                self.run,
                self.lease,
                action,
            )
            .await?;
            return Ok(
                serde_json::json!({"task": self.task, "run": receipt.run,
                "lease": receipt.lease, "state": state,
                "review": "退出事实已确认，执行排空后应用状态与结论"})
                .into(),
            );
        }
        let resource_permit =
            crate::resources::admission::prepare(self, &spec, &call).await?;
        let (tx, mut rx) = mpsc::channel(16);
        let (context, observer) = observer;
        let events = magumu_agent::EventsClient::new(observer.object, context)
            .map_err(kernel_adapter::convert::bridge)?;
        let call_id = magumu_agent::InvocationId(call.id.clone());
        let progress = tokio::task::spawn_local(async move {
            while let Some(text) = rx.recv().await {
                events
                    .publish(magumu_agent::Event::Progress {
                        invocation: call_id.clone(),
                        message: text,
                    })
                    .await
                    .map_err(kernel_adapter::convert::bridge)?
                    .map_err(|error| {
                        Error::Protocol(error.message.to_string())
                    })?;
            }
            Ok::<_, Error>(())
        });
        let (client, run, check_spec, check_call) =
            (self.client.clone(), self.run, spec.clone(), call.clone());
        let result = self
            .tools
            .execute_content_checked(
                &spec,
                ToolContext {
                    subject: self.subject,
                    agent: self.agent.id,
                    task: self.task,
                    run: self.run,
                    workspace: self.agent.workspace.clone(),
                    cancel: self.cancel.clone(),
                    progress: tx,
                },
                call.arguments,
                move || {
                    Box::pin(async move {
                        match crate::components::policy::authorize(
                            &client,
                            run,
                            check_spec.clone(),
                            check_call,
                            true,
                        )
                        .await?
                        {
                            Authorization::Allowed => {
                                if matches!(
                                    check_spec.permission,
                                    Permission::Write | Permission::Execute
                                ) && !check_spec
                                    .name
                                    .starts_with("resource.")
                                {
                                    crate::resources::admission::check(
                                        &client.application(),
                                        run,
                                        resource_permit,
                                    )
                                    .await?;
                                }
                                Ok(())
                            }
                            _ => Err(Error::PermissionDenied(
                                "authorization changed while queued".into(),
                            )),
                        }
                    })
                },
            )
            .await;
        let progress = progress
            .await
            .map_err(|error| Error::Protocol(error.to_string()))?;
        result.and_then(|value| progress.map(|()| value))
    }
}
/// 只有最终模型工具输出转换为JSON；内部准备完成信号保持名义枚举。
fn prepared_output(answer: crate::components::policy::Answer) -> Result<Value> {
    match answer {
        crate::components::policy::Answer::Subagent { run, result, error } => {
            Ok(json!({"run": run, "result": result, "error": error}))
        }
        crate::components::policy::Answer::Knowledge { page } => {
            Ok(serde_json::to_value(page)?)
        }
        crate::components::policy::Answer::PreparedLua => Ok(json!({
            "registered": true,
            "visible_from": "next model request if allowed by role"
        })),
        _ => Err(Error::Protocol("expected Lua preparation result".into())),
    }
}
fn question_output(answer: crate::components::policy::Answer) -> Result<Value> {
    match answer {
        crate::components::policy::Answer::User { text } => {
            Ok(json!({"answer": text}))
        }
        _ => Err(Error::Protocol("expected user answer".into())),
    }
}
fn require_approval(answer: crate::components::policy::Answer) -> Result<()> {
    match answer {
        crate::components::policy::Answer::Approval { allowed: true } => Ok(()),
        crate::components::policy::Answer::Approval { allowed: false } => {
            Err(crate::permission::PermissionDenied::error(
                crate::permission::DenialKind::Human,
                0,
            ))
        }
        _ => Err(Error::Protocol("expected approval answer".into())),
    }
}

#[cfg(test)]
mod projection_replay_tests {
    use super::*;
    use magumu_context::PromptInstructionsExt;

    #[test]
    fn projection_filters_cached_replay_on_a_clone_only() {
        let mut foreign = Message::text("assistant", "body_a");
        foreign.replay = Some(ModelReplay {
            domain: "a".into(),
            items: vec![json!({
                "type": "reasoning",
                "encrypted_content": "opaque_a",
            })],
            summary: vec![],
        });
        let mut own = Message::text("assistant", "body_b");
        own.replay = Some(ModelReplay {
            domain: "b".into(),
            items: vec![json!({
                "type": "reasoning",
                "encrypted_content": "opaque_b",
            })],
            summary: vec![],
        });
        let mut session = Session {
            id: 7,
            messages: vec![foreign.clone(), own.clone()],
            summaries: vec![],
            context_tokens: 0,
            context_revision: 0,
            recovery: RecoveryState::default(),
        };
        let builder = ContextBuilder {
            limit: 100_000,
            output_reserve: 4096,
            margin: 1024,
        };
        let mut cached = builder
            .materialize_frozen(
                &session,
                &crate::PromptInstructions::interactive("rules").assemble(),
                "live",
                &[],
                &DemoModel,
                "b",
            )
            .unwrap()
            .materialization;
        cached.system.replay = foreign.replay.clone();
        cached.entries[0].projected = Some(foreign);
        cached.entries[1].projected = Some(own);
        session.recovery.materialized = Some(cached);
        let before = serde_json::to_value(&session).unwrap();
        let mut expected = session.clone();
        expected.messages[0].replay = None;
        let cached = expected.recovery.materialized.as_mut().unwrap();
        cached.system.replay = None;
        cached.entries[0].projected.as_mut().unwrap().replay = None;

        let projected = projection_session(&session, Some("b"));

        assert_eq!(
            serde_json::to_value(&projected).unwrap(),
            serde_json::to_value(&expected).unwrap()
        );
        assert_eq!(serde_json::to_value(&session).unwrap(), before);
        assert_eq!(
            serde_json::to_value(projection_session(&session, None)).unwrap(),
            before
        );
    }
}

#[cfg(test)]
mod answer_tests {
    use super::*;
    use crate::components::policy::Answer;

    #[test]
    fn answers_preserve_user_text_and_reject_cross_branch_payloads() {
        for text in [
            "allow",
            "deny",
            "{\"Ok\":{\"registered\":true}}",
            "\n原文\n",
        ] {
            let answer = Answer::User { text: text.into() };
            assert_eq!(
                question_output(answer.clone()).unwrap(),
                json!({"answer": text})
            );
            assert!(matches!(
                prepared_output(answer.clone()),
                Err(Error::Protocol(_))
            ));
            assert!(matches!(
                require_approval(answer),
                Err(Error::Protocol(_))
            ));
        }
        assert!(require_approval(Answer::Approval { allowed: true }).is_ok());
        assert!(matches!(
            require_approval(Answer::Approval { allowed: false }),
            Err(Error::PermissionRejected(
                crate::permission::PermissionDenied {
                    kind: crate::permission::DenialKind::Human,
                    ..
                }
            ))
        ));
        assert_eq!(
            prepared_output(Answer::PreparedLua).unwrap()["registered"],
            true
        );
        assert!(matches!(
            question_output(Answer::PreparedLua),
            Err(Error::Protocol(_))
        ));
        assert!(matches!(
            prepared_output(Answer::Approval { allowed: true }),
            Err(Error::Protocol(_))
        ));
    }
}

#[cfg(test)]
mod compression_timeout_tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn timeout_preserves_protocol_error_after_real_drain() {
        let parent = tokio_util::sync::CancellationToken::new();
        let child = parent.child_token();
        let started = tokio::time::Instant::now();
        let work = async {
            child.cancelled().await;
            tokio::time::sleep(Duration::from_secs(2)).await;
            Err::<(), _>(Error::Protocol("drained protocol failure".into()))
        };
        let result = await_candidate(
            work,
            &parent,
            &child,
            Some(Duration::from_millis(7)),
        )
        .await;
        assert!(matches!(result, Err(Error::Protocol(text))
            if text == "drained protocol failure"));
        assert!(started.elapsed() >= Duration::from_millis(2007));
        assert!(!parent.is_cancelled());
    }

    #[tokio::test(start_paused = true)]
    async fn timed_out_candidate_is_cancelled_and_retryable() {
        let parent = tokio_util::sync::CancellationToken::new();
        let child = parent.child_token();
        let work = async {
            child.cancelled().await;
            Err::<(), _>(Error::Cancelled)
        };
        let error = await_candidate(
            work,
            &parent,
            &child,
            Some(Duration::from_millis(10)),
        )
        .await
        .unwrap_err();
        assert!(matches!(error, Error::Model(_)));
        assert!(retry_task_model(&error));
    }

    #[tokio::test]
    async fn parent_cancellation_wins_over_timeout() {
        let parent = tokio_util::sync::CancellationToken::new();
        let child = parent.child_token();
        parent.cancel();
        let work = async {
            child.cancelled().await;
            Err::<(), _>(Error::Cancelled)
        };
        assert!(matches!(
            await_candidate(work, &parent, &child, None).await,
            Err(Error::Cancelled)
        ));
    }

    #[tokio::test(start_paused = true)]
    async fn unlimited_candidate_survives_old_deadline() {
        let parent = tokio_util::sync::CancellationToken::new();
        let child = parent.child_token();
        let started = tokio::time::Instant::now();
        let work = async {
            tokio::time::sleep(Duration::from_secs(61)).await;
            Ok(42)
        };
        assert_eq!(
            await_candidate(work, &parent, &child, None).await.unwrap(),
            42
        );
        assert!(started.elapsed() >= Duration::from_secs(61));
        assert!(!child.is_cancelled());
    }

    #[tokio::test(start_paused = true)]
    async fn timeout_keeps_late_success_after_real_drain() {
        let parent = tokio_util::sync::CancellationToken::new();
        let child = parent.child_token();
        let started = tokio::time::Instant::now();
        let work = async {
            child.cancelled().await;
            tokio::time::sleep(Duration::from_secs(2)).await;
            Ok(42)
        };
        let result = await_candidate(
            work,
            &parent,
            &child,
            Some(Duration::from_millis(7)),
        )
        .await;
        assert_eq!(result.unwrap(), 42);
        assert!(started.elapsed() >= Duration::from_millis(2007));
        assert!(!parent.is_cancelled());
    }

    #[tokio::test(start_paused = true)]
    async fn timeout_preserves_partial_effects_after_real_drain() {
        let parent = tokio_util::sync::CancellationToken::new();
        let child = parent.child_token();
        let work = async {
            child.cancelled().await;
            tokio::time::sleep(Duration::from_secs(2)).await;
            Err::<(), _>(Error::PartialEffects("drained".into()))
        };
        let result = await_candidate(
            work,
            &parent,
            &child,
            Some(Duration::from_millis(7)),
        )
        .await;
        assert!(matches!(result, Err(Error::PartialEffects(text))
            if text == "drained"));
    }

    #[tokio::test(start_paused = true)]
    async fn unlimited_parent_cancel_waits_for_real_drain() {
        let parent = tokio_util::sync::CancellationToken::new();
        let child = parent.child_token();
        let drained = std::cell::Cell::new(false);
        let started = tokio::time::Instant::now();
        let trigger = async {
            tokio::time::sleep(Duration::from_secs(31)).await;
            parent.cancel();
        };
        let work = async {
            child.cancelled().await;
            tokio::time::sleep(Duration::from_secs(2)).await;
            drained.set(true);
            Ok(())
        };
        let (result, ()) =
            tokio::join!(await_candidate(work, &parent, &child, None), trigger);
        assert!(matches!(result, Err(Error::Cancelled)));
        assert!(drained.get());
        assert!(started.elapsed() >= Duration::from_secs(33));
    }

    proptest::proptest! {
        #[test]
        fn finite_deadlines_use_exact_milliseconds(ms in 1u64..120_000) {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_time()
                .start_paused(true)
                .build()
                .unwrap();
            runtime.block_on(async {
                let parent = tokio_util::sync::CancellationToken::new();
                let child = parent.child_token();
                let started = tokio::time::Instant::now();
                let work = async {
                    child.cancelled().await;
                    Err::<(), _>(Error::Cancelled)
                };
                let limit = Duration::from_millis(ms);
                let result = await_candidate(
                    work,
                    &parent,
                    &child,
                    Some(limit),
                ).await;
                assert!(matches!(result, Err(Error::Model(_))));
                assert_eq!(started.elapsed(), limit);
                assert!(!parent.is_cancelled());
            });
        }
    }
}
