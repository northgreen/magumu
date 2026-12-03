//! 一次Run的执行者：读取不可变输入，经组件调用能力，再将事实交回Coordinator
//!
//! Worker不直接修改业务状态；上下文提交检查revision，工具执行检查实时授权与lease。
//! 取消后仍须收尾已接受的调用，不能因丢弃future而假定外部副作用没有发生
use super::{Prepared, Worker, WorkerEvent};
use crate::components::context::{compress, retry_task_model};
use crate::components::policy::Decision as Authorization;
use crate::coordinator::Input;
use crate::*;
use serde_json::{Value, json};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};
use tracing::Instrument;

type Generation = (String, Vec<ToolCall>, ModelFinish, Option<ModelReplay>);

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

#[path = "tool_batch.rs"]
mod tool_batch;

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
    fn audit(&self, session: &Session) -> crate::network_audit::Correlation {
        let mut source = crate::network_audit::Correlation::project(
            &session.recovery.project.id,
        );
        source.agent = Some(self.agent.id);
        source.task = matches!(self.subject, ExecutionSubject::Task(_))
            .then_some(self.task);
        source.subject = Some(self.subject);
        source.run = Some(self.run);
        source.session = Some(session.id);
        source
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
        let (tx, rx) = oneshot::channel();
        self.send(WorkerEvent::Prepare {
            run: self.run,
            model: model.map(str::to_owned),
            thinking,
            catalog: crate::components::catalog::snapshot(
                &self.client.application(),
            )
            .await?,
            reply: tx,
        })
        .await?;
        let mut prepared = rx.await.map_err(|_| Error::Interrupted)??;
        let input = crate::components::context::Projection {
            role: Some(prepared.role.clone()),
            workspace: prepared.workspace.clone(),
            session: projection_session(
                &prepared.session,
                prepared.replay_domain.as_deref(),
            ),
            builder: prepared.builder.clone(),
            system: prepared.system.clone(),
            live: prepared.live.clone(),
            tools: prepared.request.tools.clone(),
            model: prepared.model_name.clone(),
        };
        let projected = match crate::components::context::project(
            &self.client.application(),
            input,
        )
        .await
        {
            Ok(value) => value,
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
        let compression_opportunity =
            projected.materialization.as_ref().is_none_or(|view| {
                view.reason != crate::MaterializationReason::PrefixReplay
            });
        prepared.instructions = projected.instructions;
        crate::capability::service::snapshot(&self.client.application())
            .await?;
        let (tx, rx) = oneshot::channel();
        self.send(WorkerEvent::ContextBuilt {
            catalog: crate::components::catalog::snapshot(
                &self.client.application(),
            )
            .await?,
            tools: prepared.request.tools.clone(),
            selection: prepared.selection.clone(),
            materialization_epoch: prepared
                .session
                .recovery
                .materialization_epoch,
            run: self.run,
            revision: prepared.session.context_revision,
            binding_revision: prepared.binding_revision,
            policy_revision: prepared.policy_revision,
            prompt: messages[0].content.clone(),
            tokens,
            knowledge_visible: crate::knowledge::visible_entries(
                &messages,
                &prepared.session,
            ),
            materialization: projected.materialization.map(Box::new),
            reply: tx,
        })
        .await?;
        rx.await.map_err(|_| Error::Interrupted)??;
        prepared.request.messages = messages;
        if let Some(domain) = &prepared.replay_domain {
            crate::model_selection::failover::discard_foreign_replay(
                &mut prepared.request.messages,
                domain,
            );
        }
        // 默认物化器按契约将实时状态追加在末尾；外部投影器不猜正文。
        let runtime = materialized
            .then(|| prepared.request.messages.len().checked_sub(1))
            .flatten();
        prepared.context_usage = Some(crate::ContextUsage::attribute(
            &prepared.request,
            tokens,
            prepared.builder.limit,
            prepared.builder.output_reserve,
            prepared.builder.budget()?,
            crate::context_usage::UsageLayout {
                materialized,
                runtime,
                run: Some(self.run),
                draft: None,
            },
        ));
        prepared.over_budget = tokens > prepared.builder.budget()?;
        prepared.compress = compression_opportunity
            && tokens > prepared.builder.budget()? * 4 / 5;
        Ok(prepared)
    }
    pub async fn execute(self) {
        let client = self.client.clone();
        let run = self.run;
        let result = self.execute_scoped().await;
        let _ = client
            .tx
            .send(Input::Worker(WorkerEvent::Done { run, result }))
            .await;
    }
    /// 一次性入口防止依赖重新激活导致请求重放；Scope包住本次Run的全部派生资源
    async fn execute_scoped(self) -> Result<()> {
        let application = self.client.application();
        let scope = application
            .scope(format!("run:{}:task:{}", self.run, self.task), vec![])
            .await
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
        result.and(cleanup)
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
        let mut first_error = None;
        for (model, builder, output_limit) in &prepared.summary_models {
            let input = crate::components::context::Compression {
                audit: Some(self.audit(&prepared.session)),
                thinking: prepared.summary_thinking.clone(),
                output_limit: *output_limit,
                session: prepared.session.clone(),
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
    async fn request(&self, prepared: Prepared) -> Result<Prepared> {
        if !prepared.compress {
            return Ok(prepared);
        }
        tracing::info!(
            event = "compression_started",
            session = prepared.session.id,
            context_revision = prepared.session.context_revision,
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
            .compress_routed(&prepared, compression_cancel.clone())
            .await;
        self.send(WorkerEvent::Phase {
            run: self.run,
            state: RunState::Generating,
        })
        .await?;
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
                self.send(WorkerEvent::Summary {
                    run: self.run,
                    generation: prepared.session.recovery.historian_generation,
                    session: prepared.session.id,
                    revision: prepared.session.context_revision,
                    result: Err(error.clone()),
                })
                .await?;
                if prepared.over_budget {
                    return Err(error);
                }
                return Ok(prepared);
            }
        };
        let Some(summary) = summary else {
            if prepared.over_budget {
                return Err(Error::ContextBudgetExceeded);
            }
            return Ok(prepared);
        };
        let mut candidate = prepared.session.clone();
        candidate.summaries.push(summary.clone());
        if let Err(error) = crate::components::context::project(
            &self.client.application(),
            crate::components::context::Projection {
                role: Some(prepared.role.clone()),
                workspace: prepared.workspace.clone(),
                session: candidate,
                builder: prepared.builder.clone(),
                system: prepared.system.clone(),
                live: prepared.live.clone(),
                tools: prepared.request.tools.clone(),
                model: prepared.model_name.clone(),
            },
        )
        .await
        {
            tracing::warn!(
                event = "compression_candidate_rejected",
                error_kind = error.kind(),
                fallback_allowed = !prepared.over_budget,
                "压缩候选未通过预算检查"
            );
            self.send(WorkerEvent::Summary {
                run: self.run,
                generation: prepared.session.recovery.historian_generation,
                session: prepared.session.id,
                revision: prepared.session.context_revision,
                result: Err(error.clone()),
            })
            .await?;
            if prepared.over_budget {
                return Err(error);
            }
            return Ok(prepared);
        }
        self.send(WorkerEvent::Summary {
            run: self.run,
            generation: prepared.session.recovery.historian_generation,
            session: prepared.session.id,
            revision: prepared.session.context_revision,
            result: Ok(Some(summary)),
        })
        .await?;
        let next = self.prepare_model(Some(&prepared.model_name)).await?;
        tracing::info!(
            event = "compression_completed",
            session = prepared.session.id,
            "压缩候选已提交"
        );
        if next.over_budget {
            return Err(Error::ContextBudgetExceeded);
        }
        Ok(next)
    }
    pub(crate) async fn loop_run(&self) -> Result<()> {
        if self.agent.backend.is_some() {
            return super::external::run(self).await;
        }
        let mut seen_calls = std::collections::BTreeSet::new();
        let mut remaining = self.max_steps;
        // None持续执行，有限配额逐轮扣减；取消仍在每轮边界检查。
        while remaining.is_none_or(|steps| steps > 0) {
            remaining = remaining.map(|steps| steps - 1);
            crate::resources::boundary(self).await?;
            if self.cancel.is_cancelled() || self.stop.is_cancelled() {
                return Err(Error::Cancelled);
            }
            let prepared = self.request(self.prepare().await?).await?;
            let (prepared, (text, calls, finish, replay)) =
                self.generate_routed(prepared).await?;
            let request = prepared.request;
            if calls.iter().any(|call| !seen_calls.insert(call.id.clone())) {
                return Err(Error::Protocol(
                    "tool call ID reused within a run".into(),
                ));
            }
            self.send(WorkerEvent::Messages {
                run: self.run,
                messages: vec![Message {
                    blocks: vec![],
                    replay,
                    recorded_at_ms: None,
                    run: Some(self.run),
                    finish: Some(finish),
                    role: "assistant".into(),
                    content: text,
                    calls: calls.clone(),
                    call_id: None,
                }],
            })
            .await?;
            if calls.is_empty() {
                if !matches!(self.subject, ExecutionSubject::Task(_)) {
                    return Ok(());
                }
                self.send(WorkerEvent::Messages {
                    run: self.run,
                    messages: vec![Message::text("user", format!(
                        "当前显式 Task {} 尚未提交执行完成协议。请继续处理任务与验收标准；完成后单独调用 task_complete。自然语言声明仅为正文。后续模型请求仍受持久预算约束。",
                        self.task))],
                }).await?;
                continue;
            }
            if self.run_tool_batch(&request.tools, calls).await? {
                return Ok(());
            }
            if self.cancel.is_cancelled() || self.stop.is_cancelled() {
                return Err(Error::Cancelled);
            }
        }
        if matches!(self.subject, ExecutionSubject::Task(_)) {
            Err(Error::TaskBudgetExceeded(
                TaskBudgetDimension::ModelRequests,
            ))
        } else {
            Err(Error::InvalidTransition(
                "maximum model steps exceeded".into(),
            ))
        }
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
    /// 转移只包住一次模型请求；工具循环位于此边界之外，历史工具永远不重跑。
    async fn generate_routed(
        &self,
        mut prepared: Prepared,
    ) -> Result<(Prepared, Generation)> {
        let thinking = prepared.request.thinking.clone();
        let mut pending = std::collections::VecDeque::new();
        let mut visited = std::collections::BTreeSet::new();
        let mut parent = None;
        let mut transfers = 0;
        loop {
            crate::resources::boundary(self).await?;
            visited.insert(prepared.model_name.clone());
            self.record_request(&prepared, parent).await?;
            let result =
                self.generate(&prepared, prepared.request.clone()).await;
            let error = match result {
                Ok(generation) => return Ok((prepared, generation)),
                Err(error) => error,
            };
            self.send(WorkerEvent::RequestFailed {
                run: self.run,
                error: error.clone(),
            })
            .await?;
            if !crate::model_selection::failover::eligible(&error)
                || transfers >= crate::model_selection::failover::MAX_TRANSFERS
            {
                return Err(error);
            }
            pending.extend(prepared.failover.clone());
            let target = loop {
                match pending.pop_front() {
                    Some(target) if !visited.contains(&target) => break target,
                    Some(_) => continue,
                    None => return Err(error),
                }
            };
            parent = Some(prepared.request_index);
            transfers += 1;
            prepared =
                self.prepare_frozen_model(&target, thinking.clone()).await?;
            prepared.request.thinking = thinking.clone();
            if prepared.over_budget {
                return Err(Error::ContextBudgetExceeded);
            }
        }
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
                context_revision: prepared.session.context_revision,
                runtime_context: crate::runtime_context_message(&prepared.live)
                    .content,
            }),
        })
        .await
    }
    /// 收集正文/工具/终态，并把部分正文与结束原因先送回单写者；异常终态不执行工具
    async fn generate(
        &self,
        prepared: &Prepared,
        request: ModelRequest,
    ) -> Result<(String, Vec<ToolCall>, ModelFinish, Option<ModelReplay>)> {
        let mut request = request;
        request.audit = Some(self.audit(&prepared.session));
        let (tx, mut rx) = mpsc::channel(32);
        let model = crate::components::model::client(
            self.client.application(),
            &prepared.model_name,
        );
        let generation = tokio::task::spawn_local(
            model
                .generate(request, tx, self.cancel.clone())
                .in_current_span(),
        );
        let (mut text, mut calls, mut finished) =
            (String::new(), Vec::new(), false);
        let mut ending = None;
        let mut replay = None;
        let mut batch =
            crate::components::model::batching::TextBatch::default();
        while let Some(event) = batch.recv(&mut rx).await {
            match event {
                ModelEvent::Replay(state) => {
                    state.validate(&state.domain)?;
                    if replay.replace(state).is_some() {
                        generation.abort();
                        return Err(Error::Protocol(
                            "duplicate model replay".into(),
                        ));
                    }
                }
                ModelEvent::Text(delta) => {
                    if text.len() + delta.len() > 2_097_152 {
                        generation.abort();
                        return Err(Error::Protocol(
                            "model text exceeds 2MiB per generation".into(),
                        ));
                    }
                    text.push_str(&delta);
                    self.send(WorkerEvent::Delta {
                        run: self.run,
                        text: delta,
                    })
                    .await?;
                }
                ModelEvent::Call(call) => {
                    calls.push(call);
                    if calls.len() > 64 {
                        generation.abort();
                        return Err(Error::Protocol(
                            "too many tool calls".into(),
                        ));
                    }
                }
                ModelEvent::Finished => finished = true,
                ModelEvent::End(mut finish) => {
                    finish.raw_reason = finish
                        .raw_reason
                        .map(|reason| reason.chars().take(128).collect());
                    if ending.is_some() {
                        generation.abort();
                        return Err(Error::Protocol(
                            "duplicate model end metadata".into(),
                        ));
                    }
                    ending = Some(finish);
                    finished = true;
                }
                ModelEvent::Usage { input, output } => {
                    self.send(WorkerEvent::Usage {
                        run: self.run,
                        input,
                        output,
                    })
                    .await?
                }
                ModelEvent::UsageDetails(usage) => {
                    usage.validate()?;
                    self.send(WorkerEvent::UsageDetails {
                        run: self.run,
                        usage,
                    })
                    .await?;
                }
            }
        }
        batch.report();
        let result = generation
            .await
            .map_err(|e| Error::Model(e.to_string()))
            .and_then(|result| result)
            .and_then(|()| {
                if ending
                    .as_ref()
                    .is_some_and(|finish| finish.error().is_some())
                {
                    return Ok(());
                }
                if !finished {
                    return Err(Error::Protocol(
                        "model returned without terminal event".into(),
                    ));
                }
                let mut unique = std::collections::BTreeSet::new();
                if calls
                    .iter()
                    .any(|call| call.id.is_empty() || !unique.insert(&call.id))
                {
                    return Err(Error::Protocol(
                        "empty or duplicate tool call IDs".into(),
                    ));
                }
                if text.trim().is_empty() && calls.is_empty() {
                    return Err(Error::Protocol(
                        "模型未返回文本或工具调用；请检查模型及接口格式".into(),
                    ));
                }
                Ok(())
            });
        let mut finish = ending.unwrap_or(ModelFinish {
            reason: match &result {
                Err(Error::Cancelled) => StopReason::Aborted,
                Err(_) => StopReason::Error,
                Ok(()) if !calls.is_empty() => StopReason::ToolUse,
                Ok(()) => StopReason::Stop,
            },
            raw_reason: None,
        });
        // 即使供应商声明stop，随后传输/协议失败也不能把这次调用持久化为正常结束
        if let Err(error) = &result {
            match error {
                Error::Cancelled => finish.reason = StopReason::Aborted,
                _ if finish.error().is_none() => {
                    finish.reason = StopReason::Error
                }
                _ => {}
            }
        }
        self.send(WorkerEvent::Finish {
            run: self.run,
            finish: finish.clone(),
        })
        .await?;
        if let Some(error) = result.err().or_else(|| finish.error()) {
            if !text.is_empty() {
                let mut message = Message::text("assistant", text);
                message.run = Some(self.run);
                message.finish = Some(finish);
                self.send(WorkerEvent::Messages {
                    run: self.run,
                    messages: vec![message],
                })
                .await?;
            }
            return Err(error);
        }
        Ok((text, calls, finish, replay))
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
        if spec.name == "task_complete" {
            let summary = call.arguments["summary"]
                .as_str()
                .ok_or_else(|| Error::InvalidArguments("summary".into()))?;
            let receipt = crate::components::task_completion::complete(
                &self.client.application(),
                self.client.clone(),
                self.agent.id,
                self.task,
                self.run,
                self.lease,
                summary.into(),
            )
            .await?;
            return Ok(
                serde_json::json!({"task": self.task, "run": receipt.run,
                "lease": receipt.lease, "state": "CompletionRecorded",
                "review": "完成事实已确认，执行排空后开放人工验收"})
                .into(),
            );
        }
        let resource_permit =
            crate::resources::admission::prepare(self, &spec, &call).await?;
        let (tx, mut rx) = mpsc::channel(16);
        let (client, run, call_id) =
            (self.client.clone(), self.run, call.id.clone());
        let progress = tokio::task::spawn_local(async move {
            while let Some(text) = rx.recv().await {
                let _ = client
                    .tx
                    .send(Input::Worker(WorkerEvent::Progress {
                        run,
                        call: call_id.clone(),
                        text,
                    }))
                    .await;
            }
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
        let _ = progress.await;
        result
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
            .materialize(&session, "rules", "live", &[], &DemoModel, "b")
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
