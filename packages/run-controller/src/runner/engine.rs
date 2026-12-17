//! Worker 事实的单写者提交端；检查 Run/lease/revision 后推进业务快照
//!
//! 成功摘要等待原文 Journal 屏障；失败通知按事件顺序立即保留
//! 上下文和知识可见去重按 Run 身份冻结，不能拿 Agent.current 的 Task ID 查询
use crate::coordinator::ActorClient as Client;
use crate::coordinator::Engine;
use crate::*;
use magumu_context::{ContextModel, SummaryPublication};
use magumu_session_api::source_work::{
    OwnedSourceCover, OwnedSourceSegment, OwnedSourceWindow,
    SourceWindowPublication,
};
use serde_json::Value;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

#[path = "cold_projection.rs"]
pub(super) mod cold_projection;

fn next_context_revision(revision: u64) -> Result<u64> {
    revision
        .checked_add(1)
        .ok_or_else(|| Error::Protocol("上下文修订号已耗尽".into()))
}

struct SummaryBudgetModel<'a>(&'a dyn Model);

impl ContextModel for SummaryBudgetModel<'_> {
    fn input_tokens(
        &self,
        messages: &[Message],
        tools: &[ToolSpec],
    ) -> magumu_context::Result<usize> {
        self.0
            .input_tokens(messages, tools)
            .map_err(|error| magumu_context::Failure::Host(Box::new(error)))
    }
}

pub(crate) enum WorkerEvent {
    /// 有界投影先核对宿主读集，再进入既有原子提交流程。
    WindowContextBuilt {
        publication: SourceWindowPublication,
        cold: bool,
        event: Box<WorkerEvent>,
    },
    RequestControl {
        run: Id,
        operation: crate::request_control::Operation,
    },
    CheckpointBarrier {
        run: Id,
        lease: u64,
        sequence: magumu_agent::facts::Sequence,
        reply: oneshot::Sender<Result<magumu_agent::facts::Sequence>>,
    },
    AdmitTool {
        run: Id,
        reply: oneshot::Sender<Result<()>>,
    },
    /// 完整Agent无模型生成时，仍由Actor冻结回调能力及来源修订。
    ExternalPrepare {
        run: Id,
        reply: oneshot::Sender<Result<super::external::Preparation>>,
    },
    /// 外部执行输入已冻结，实际调用前确认邮件交付。
    ExternalAdmit {
        run: Id,
        lease: u64,
        reply: oneshot::Sender<Result<()>>,
    },
    RemoteReport {
        run: Id,
        report: crate::components::execution::Report,
    },
    ResourceQuestion {
        run: Id,
        spec: ToolSpec,
        call: ToolCall,
        reason: crate::resources::ResourceError,
        reply: oneshot::Sender<Result<Authorization>>,
    },
    ResourceRecord {
        status: Box<crate::resources::Status>,
        reply: oneshot::Sender<Result<()>>,
    },
    ResourceNotice {
        run: Id,
        revision: u64,
        active: bool,
    },
    Knowledge {
        publication: magumu_knowledge::Publication,
        reply: oneshot::Sender<Result<()>>,
    },
    Finish {
        run: Id,
        request: crate::request_control::Identity,
        finish: ModelFinish,
    },
    Phase {
        run: Id,
        state: RunState,
    },
    Request {
        run: Id,
        record: Box<RequestRecord>,
    },
    Usage {
        run: Id,
        request: crate::request_control::Identity,
        input: u64,
        output: u64,
    },
    UsageDetails {
        run: Id,
        request: crate::request_control::Identity,
        usage: crate::ModelUsage,
    },
    Prepare {
        run: Id,
        lease: u64,
        model: Option<String>,
        thinking: Option<Option<magumu_knowledge::Thinking>>,
        catalog: Vec<ToolSpec>,
        reply: oneshot::Sender<Result<Prepared>>,
    },
    RequestFailed {
        run: Id,
        request: crate::request_control::Identity,
        error: Error,
    },
    /// Recheck a measured cold view without publishing a context candidate.
    CheckColdProjection {
        run: Id,
        lease: u64,
        cover: Box<OwnedSourceCover>,
        binding_revision: u64,
        policy_revision: u64,
        tools: Vec<ToolSpec>,
        selection: crate::capability::Selection,
        catalog: Vec<ToolSpec>,
        reply: oneshot::Sender<Result<()>>,
    },
    ContextBuilt {
        catalog: Vec<ToolSpec>,
        tools: Vec<ToolSpec>,
        selection: crate::capability::Selection,
        materialization_epoch: u64,
        materialization: Option<Box<ContextMaterialization>>,
        run: Id,
        revision: u64,
        binding_revision: u64,
        policy_revision: u64,
        prompt: String,
        tokens: usize,
        knowledge_visible: Vec<magumu_knowledge::Entry>,
        reply: oneshot::Sender<Result<()>>,
    },
    Delta {
        run: Id,
        text: String,
    },
    Messages {
        run: Id,
        messages: Vec<Message>,
    },
    Authorize {
        run: Id,
        spec: ToolSpec,
        call: ToolCall,
        approved: bool,
        catalog: Option<Vec<ToolSpec>>,
        reply: oneshot::Sender<Result<Authorization>>,
    },
    /// 执行已返回，结果仍等待内核整批配对与排空。
    ToolReturned {
        run: Id,
        call: String,
        finished_ms: u64,
    },
    ToolDone {
        run: Id,
        call: ToolCall,
        result: Result<Value>,
    },
    /// 自动摘要候选，回执由该次发布的 Journal checkpoint 完成。
    Summary {
        run: Id,
        binding: SummaryBinding,
        summary: Box<Summary>,
        reply: oneshot::Sender<Result<()>>,
    },
    SummaryFailed {
        error: Error,
    },
    SummaryCandidateBase {
        run: Id,
        binding: SummaryBinding,
        previous_epoch: u64,
        summary: Box<Summary>,
        reply: oneshot::Sender<Result<SummaryCandidateInput>>,
    },
    Compartments {
        session: Id,
        revision: u64,
        generation: u64,
        result: Result<Vec<Compartment>>,
    },
    Done {
        run: Id,
        result: Result<()>,
    },
    /// 仅由实际作用域关闭失败上报，与业务返回结果独立。
    CleanupFailed {
        run: Id,
        error: Error,
    },
    Progress {
        run: Id,
        call: String,
        text: String,
    },
}
/// 自动摘要发布时与 Actor 当前状态比对的准备凭据。
#[derive(Clone)]
pub(crate) struct SummaryBinding {
    model: String,
    pub(super) session: Id,
    pub(super) lease: u64,
    pub(super) revision: u64,
    pub(super) historian_generation: u64,
    pub(super) binding_revision: u64,
    pub(super) policy_revision: u64,
}

pub(crate) enum SummaryCandidateInput {
    Window(Box<(OwnedSourceWindow, crate::components::context::ColdFold)>),
    Full(Box<Session>),
}

pub(crate) struct Prepared {
    /// 运行角色名。
    pub(super) role: String,
    /// 实际请求的连接域；只过滤副本，原文及同域续写状态保持完整。
    pub(super) replay_domain: Option<String>,
    /// failover 目标列表。
    pub(super) failover: Vec<String>,
    /// 当前请求序号。
    pub(super) request_index: usize,
    /// 冻结的能力选择。
    pub(super) selection: crate::capability::Selection,
    /// 摘要候选模型及其上下文构建器与输出预算。
    pub(super) summary_models: Vec<(String, ContextBuilder, Option<usize>)>,
    /// 摘要推理等级。
    pub(super) summary_thinking: Option<magumu_knowledge::Thinking>,
    /// 压缩候选的时限。
    pub(super) compression_timeout: Option<std::time::Duration>,
    /// 最近一次上下文用量。
    pub(super) context_usage: Option<ContextUsage>,
    /// 当前工作区。
    pub(super) workspace: crate::protocol::PathValue,
    /// 指令清单快照。
    pub(super) instructions: Option<crate::instructions::InstructionInventory>,
    /// 能力绑定修订号。
    pub(super) binding_revision: u64,
    /// 权限策略修订号。
    pub(super) policy_revision: u64,
    /// 组装好的模型请求。
    pub(super) request: ModelRequest,
    /// 冷摘要使用的冻结视图；与原文分页共同决定读取范围。
    pub(super) frozen: Option<FrozenSummaryView>,
    /// 显式重建输入。TODO：替换为分段读取的冷重建计划。
    pub(super) session: Option<Session>,
    /// 有效缓存的真实来源工作集；与完整重建输入互斥。
    pub(super) window: Option<OwnedSourceWindow>,
    pub(super) cold_fold: Option<crate::components::context::ColdFold>,
    /// 上下文构建器。
    pub(super) builder: ContextBuilder,
    /// 是否请求压缩。
    pub(super) compress: bool,
    /// 是否超出硬预算。
    pub(super) over_budget: bool,
    /// 系统提示词。
    pub(super) system: PromptInstructions,
    /// 实时运行数据段。
    pub(super) live: String,
    /// 实际模型名。
    pub(super) model_name: String,
}
/// 冷摘要绑定的冻结视图及原文总量。
pub(crate) struct FrozenSummaryView {
    /// 冻结原文所属项目；打开持久视图时复核此身份。
    pub(super) project: String,
    /// 原文的连续闭合范围。
    pub(super) range: std::ops::Range<usize>,
    /// 末组的中断由规划时的同版历史确认。
    pub(super) final_interrupted: bool,
    /// 冻结时的原文总量。
    pub(super) absolute_total: usize,
    pub(super) rejected_projection_bytes: Option<usize>,
    pub(super) cold_projection: Option<Box<OwnedSourceCover>>,
    pub(super) confirmed_summary_slots:
        Vec<super::archived_slot::ArchivedMessageSlot>,
    historian_generation: u64,
}

impl Prepared {
    pub(super) fn summary_binding(&self, lease: u64) -> Result<SummaryBinding> {
        Ok(SummaryBinding {
            model: self.model_name.clone(),
            session: self.session_id()?,
            lease,
            revision: self.context_revision()?,
            historian_generation: match self.cold_view() {
                Some((view, _)) => view.historian_generation,
                None => self.recovery()?.historian_generation,
            },
            binding_revision: self.binding_revision,
            policy_revision: self.policy_revision,
        })
    }
    pub(super) fn full_summary_candidate(
        &self,
        summary: &Summary,
    ) -> Result<SummaryCandidateInput> {
        let session = self.full_session()?;
        // A cached dense input may replay its baseline and publish an M1 delta.
        if self.frozen.is_some()
            && session.recovery.materialized.is_none()
            && let Some(window) = cold_fold::freeze_candidate(
                session,
                summary,
                session.recovery.materialization_epoch,
                self.replay_domain.as_deref(),
            )?
        {
            return Ok(SummaryCandidateInput::Window(Box::new(window)));
        }
        Ok(SummaryCandidateInput::Full(Box::new(session.clone())))
    }

    pub(super) fn full_session(&self) -> Result<&Session> {
        match (&self.session, &self.window) {
            (Some(session), None) => Ok(session),
            _ => Err(Error::SourceWindowRebuildRequired(
                MaterializationReason::InvalidMaterialization,
            )),
        }
    }
    pub(super) fn cold_view(
        &self,
    ) -> Option<(&FrozenSummaryView, &OwnedSourceCover)> {
        let view = self.frozen.as_ref()?;
        Some((view, view.cold_projection.as_deref()?))
    }

    pub(super) fn session_id(&self) -> Result<Id> {
        if let Some((_, cover)) = self.cold_view() {
            return Ok(cover.session);
        }
        match (&self.session, &self.window) {
            (Some(session), None) => Ok(session.id),
            (None, Some(window)) => Ok(window.session),
            _ => {
                Err(Error::Protocol("上下文工作集必须恰好选择一种输入".into()))
            }
        }
    }
    pub(super) fn context_revision(&self) -> Result<u64> {
        if let Some((_, cover)) = self.cold_view() {
            return Ok(cover.context_revision);
        }
        match (&self.session, &self.window) {
            (Some(session), None) => Ok(session.context_revision),
            (None, Some(window)) => Ok(window.context_revision),
            _ => {
                Err(Error::Protocol("上下文工作集必须恰好选择一种输入".into()))
            }
        }
    }
    pub(super) fn recovery(&self) -> Result<&RecoveryState> {
        match (&self.session, &self.window) {
            (Some(session), None) => Ok(&session.recovery),
            (None, Some(window)) => Ok(&window.recovery),
            _ => {
                Err(Error::Protocol("上下文工作集必须恰好选择一种输入".into()))
            }
        }
    }
}

fn window_fingerprint(value: &(impl serde::Serialize + ?Sized)) -> Result<u64> {
    Ok(magumu_context::json_fingerprint(value)?)
}

/// 仅宿主在不可变原文及已登记来源下签发；暂以目录扫描替代持久覆盖索引。
fn source_window_cover(session: &Session) -> Result<Option<OwnedSourceCover>> {
    let state = &session.recovery;
    let Some(cached) = state.materialized.as_ref() else {
        return Ok(None);
    };
    if cached.source_count > state.sources.len()
        || state.sources.len() > session.messages.len()
        || cached.epoch != state.materialization_epoch
        || cached.project != state.project.id
        || cached.expired(now_ms())
    {
        return Ok(None);
    }
    let mut previous = 0;
    let mut source_digest = 0xcbf29ce484222325u64;
    for (ordinal, source) in state.sources.iter().enumerate() {
        if source.ordinal != ordinal
            || source.reference.session != session.id
            || source.reference.project != state.project
            || source.reference.part != SourcePart::Message
            || source.reference.message <= previous
            || source.reference.message > state.next_message
        {
            return Ok(None);
        }
        previous = source.reference.message;
        if ordinal < cached.source_count {
            source_digest = (source_digest
                ^ source.reference.digest
                ^ source.reference.message)
                .wrapping_mul(0x100000001b3);
        }
    }
    let visibility_digest = window_fingerprint(&(
        state.hidden_messages(),
        &state.deleted_sources,
        &state.restored,
    ))?;
    let summaries_digest =
        window_fingerprint(&(&session.summaries, &state.compartments))?;
    if source_digest != cached.source_digest
        || visibility_digest != cached.visibility_digest
        || summaries_digest != cached.summaries_digest
    {
        return Ok(None);
    }
    Ok(Some(OwnedSourceCover {
        session: session.id,
        project: state.project.id.clone(),
        context_revision: session.context_revision,
        recovery_revision: state.revision,
        epoch: state.materialization_epoch,
        end: cached.source_count,
        source_digest,
        visibility_digest,
        summaries_digest,
        // TODO(source-window-root)：接入固定持久根和实体版本读取凭据。
        view: None,
    }))
}

/// 先选绝对坐标，再复制原文；Some 投影直接沿物化基线重放。
fn freeze_source_window(
    session: &Session,
    builder: &ContextBuilder,
    system: &PromptInstructions,
    tools: &[ToolSpec],
    model: &str,
) -> Result<Option<OwnedSourceWindow>> {
    let Some(cover) = source_window_cover(session)? else {
        return Ok(None);
    };
    let Some(cached) = session.recovery.materialized.as_ref() else {
        return Ok(None);
    };
    // 冻结采用与Worker实际发送相同的工具投影及运行层，避免每轮误判重建。
    let tools = magumu_tools_provider::object::project(tools);
    let mut system = system.clone();
    if let Some(runtime) = system.runtime.as_mut() {
        runtime.tools = tools.iter().map(|tool| tool.name.clone()).collect();
    }
    let definitions: Vec<_> = tools
        .iter()
        .map(|tool| (&tool.name, &tool.description, &tool.input))
        .collect();
    if cached.format_version != 4
        || cached.model != model
        || cached.system.role != "system"
        || cached.system_digest != window_fingerprint(&system.assemble())?
        || cached.system_digest != window_fingerprint(&cached.system.content)?
        || cached.tools_digest != window_fingerprint(&definitions)?
        || cached.budget != builder.budget()?
        || session.recovery.sources.len() != session.messages.len()
        || cached
            .entries
            .iter()
            .any(|entry| entry.ordinal >= cached.source_count)
        || cached
            .entries
            .windows(2)
            .any(|pair| pair[0].ordinal >= pair[1].ordinal)
    {
        return Ok(None);
    }
    let ordinals = cached
        .entries
        .iter()
        .filter(|entry| entry.projected.is_none())
        .map(|entry| entry.ordinal)
        .chain(cached.source_count..session.messages.len());
    freeze_selected_window(session, cover, ordinals, Some(cached)).map(Some)
}

fn freeze_selected_window(
    session: &Session,
    cover: OwnedSourceCover,
    ordinals: impl IntoIterator<Item = usize>,
    cached: Option<&ContextMaterialization>,
) -> Result<OwnedSourceWindow> {
    assemble_source_window(
        &session.recovery,
        session.messages.len(),
        cover,
        ordinals,
        cached,
        |range| {
            session
                .messages
                .get(range)
                .map(<[Message]>::to_vec)
                .ok_or(Error::Recovery(RecoveryError::MissingSource))
        },
    )
}

/// Read only the contiguous ranges selected for the model projection.
fn assemble_source_window(
    state: &RecoveryState,
    absolute_total: usize,
    cover: OwnedSourceCover,
    ordinals: impl IntoIterator<Item = usize>,
    cached: Option<&ContextMaterialization>,
    mut read: impl FnMut(std::ops::Range<usize>) -> Result<Vec<Message>>,
) -> Result<OwnedSourceWindow> {
    let mut ordinals = ordinals.into_iter().peekable();
    let mut segments = Vec::new();
    while let Some(start) = ordinals.next() {
        let mut end = start + 1;
        while ordinals.peek() == Some(&end) {
            ordinals.next();
            end += 1;
        }
        let sources = state
            .sources
            .get(start..end)
            .ok_or(Error::Recovery(RecoveryError::MissingSource))?;
        let messages = read(start..end)?;
        if messages.len() != sources.len() {
            return Err(Error::Recovery(RecoveryError::MissingSource));
        }
        segments.push(OwnedSourceSegment {
            start,
            messages,
            sources: sources.to_vec(),
        });
    }
    let sources: Vec<_> = segments
        .iter()
        .flat_map(|segment| segment.sources.iter().cloned())
        .collect();
    let ids: std::collections::BTreeSet<_> = sources
        .iter()
        .map(|source| source.reference.message)
        .collect();
    let recovery = RecoveryState {
        project: state.project.clone(),
        sources,
        operations: state
            .operations
            .iter()
            .filter(|operation| ids.contains(&operation.source.message))
            .cloned()
            .collect(),
        deleted_sources: state
            .deleted_sources
            .iter()
            .filter(|id| ids.contains(id))
            .copied()
            .collect(),
        restored: state
            .restored
            .iter()
            .filter(|id| ids.contains(id))
            .copied()
            .collect(),
        next_message: state.next_message,
        next_operation: state.next_operation,
        revision: state.revision,
        materialization_epoch: state.materialization_epoch,
        historian_generation: state.historian_generation,
        stats: state.stats.clone(),
        // 摘要已冻结在 m0/m1，恢复源目录只登记本片段。
        ..RecoveryState::default()
    };
    Ok(OwnedSourceWindow {
        session: cover.session,
        project: state.project.id.clone(),
        context_revision: cover.context_revision,
        recovery_revision: state.revision,
        epoch: state.materialization_epoch,
        absolute_total,
        segments,
        summaries: Vec::new(),
        recovery,
        materialization: cached.cloned(),
        valid_covers: vec![cover],
        view: None,
        entities: Vec::new(),
    })
}

#[path = "cold_fold.rs"]
mod cold_fold;

fn verify_window_publication(
    session: &Session,
    publication: &SourceWindowPublication,
) -> Result<()> {
    verify_prepared_publication(session, publication, false)
}

fn verify_prepared_publication(
    session: &Session,
    publication: &SourceWindowPublication,
    cold: bool,
) -> Result<()> {
    if session.id != publication.session
        || session.context_revision != publication.context_revision
        || session.recovery.revision != publication.recovery_revision
        || session.recovery.materialization_epoch != publication.epoch
        || session.messages.len() != publication.absolute_total
    {
        return Err(Error::Conflict {
            expected: publication.context_revision,
            actual: session.context_revision,
        });
    }
    if publication.view.is_some() || !publication.entities.is_empty() {
        return Err(Error::Protocol("持久来源读集需要固定根核验".into()));
    }
    let current = if cold {
        cold_fold::complete_cover(session)?
    } else {
        source_window_cover(session)?
    }
    .ok_or(Error::Recovery(RecoveryError::SourceChanged))?;
    let [cover] = publication.covers.as_slice() else {
        return Err(Error::Recovery(RecoveryError::SourceChanged));
    };
    if cover.session != current.session
        || cover.project != current.project
        || cover.context_revision != current.context_revision
        || cover.recovery_revision != current.recovery_revision
        || cover.epoch != current.epoch
        || cover.end != current.end
        || cover.source_digest != current.source_digest
        || cover.visibility_digest != current.visibility_digest
        || cover.summaries_digest != current.summaries_digest
        || cover.view != current.view
        || publication.sources.iter().any(|source| {
            session.recovery.sources.get(source.ordinal) != Some(source)
        })
    {
        return Err(Error::Recovery(RecoveryError::SourceChanged));
    }
    Ok(())
}

pub(crate) enum Authorization {
    Pending(oneshot::Receiver<Result<crate::components::policy::Answer>>),
    Allowed,
    Wait(oneshot::Receiver<Result<crate::components::policy::Answer>>),
    Question(oneshot::Receiver<Result<crate::components::policy::Answer>>),
    Special(Value),
}
#[derive(Clone)]
pub(crate) struct Worker {
    pub compression_context: Option<composition_compat::GuestContext>,
    /// 执行租约版本。
    pub lease: u64,
    /// 执行主体：会话轮次、显式任务或内部子域。
    pub subject: ExecutionSubject,
    /// 资源项目域。
    pub resource_project: String,
    /// 资源租约版本。
    pub resource_lease: u64,
    /// 当前 Run ID。
    pub run: Id,
    /// 启动时的 agent 快照。
    pub agent: Agent,
    /// 当前任务 ID。
    pub task: Id,
    /// 公开客户端句柄。
    pub client: Client,
    /// 工具目录。
    pub tools: Tools,
    /// 最大步数；None 表示不设上限。
    pub max_steps: Option<usize>,
    /// 工具批次的执行策略。
    pub tool_execution: crate::config::ToolExecutionMode,
    /// 硬取消信号。
    pub cancel: CancellationToken,
    /// 温和停止信号。
    pub stop: CancellationToken,
}

impl Engine {
    pub(crate) fn worker(&mut self, event: WorkerEvent) {
        let fact_run = match &event {
            WorkerEvent::Messages { run, .. }
            | WorkerEvent::Delta { run, .. }
            | WorkerEvent::Finish { run, .. }
            | WorkerEvent::Phase { run, .. }
            | WorkerEvent::Request { run, .. }
            | WorkerEvent::Usage { run, .. }
            | WorkerEvent::UsageDetails { run, .. }
            | WorkerEvent::ToolReturned { run, .. }
            | WorkerEvent::ToolDone { run, .. }
            | WorkerEvent::Progress { run, .. }
            | WorkerEvent::RemoteReport { run, .. } => Some(*run),
            _ => None,
        };
        if fact_run.is_some_and(|run| !self.controls.contains_key(&run)) {
            return;
        }
        let event = match event {
            WorkerEvent::Authorize { reply, .. }
                if self.client.application().cancellation().is_cancelled() =>
            {
                let _ = reply.send(Err(Error::Cancelled));
                return;
            }
            event => event,
        };
        if matches!(
            event,
            WorkerEvent::Authorize { .. }
                | WorkerEvent::AdmitTool { .. }
                | WorkerEvent::ResourceQuestion { .. }
                | WorkerEvent::Knowledge { .. }
                | WorkerEvent::Prepare { .. }
                | WorkerEvent::ExternalPrepare { .. }
                | WorkerEvent::Compartments { .. }
                | WorkerEvent::Summary { .. }
        ) && !self.commits.is_empty()
        {
            // 只有摘要发布需要等待原文落盘；错误通知须先于后续回复和终态可见。
            crate::checkpoint::observe_gate(
                &event,
                self.commits.len(),
                self.commits.last_key_value().map(|(sequence, _)| *sequence),
            );
            self.deferred_workers.push(event);
            return;
        }
        self.worker_dispatch(event);
    }
    /// 按事件种类转入对应的提交方法。
    fn worker_dispatch(&mut self, event: WorkerEvent) {
        match event {
            WorkerEvent::RequestControl { run, operation } => {
                self.request_control(run, operation)
            }
            WorkerEvent::CheckpointBarrier {
                run,
                lease,
                sequence,
                reply,
            } => self.worker_checkpoint_barrier(run, lease, sequence, reply),
            WorkerEvent::AdmitTool { run, reply } => {
                self.worker_admit_tool(run, reply)
            }
            WorkerEvent::RemoteReport { run, report } => {
                self.worker_remote_report(run, report)
            }
            WorkerEvent::ResourceQuestion {
                run,
                spec,
                call,
                reason,
                reply,
            } => self.worker_resource_question(run, spec, call, reason, reply),
            WorkerEvent::ResourceRecord { status, reply } => {
                self.worker_resource_record(status, reply)
            }
            WorkerEvent::ResourceNotice {
                run,
                revision,
                active,
            } => self.worker_resource_notice(run, revision, active),
            WorkerEvent::Knowledge { publication, reply } => {
                self.worker_knowledge(publication, reply)
            }
            WorkerEvent::Compartments {
                session,
                revision,
                generation,
                result,
            } => {
                self.worker_compartments(session, revision, generation, result)
            }
            WorkerEvent::Finish {
                run,
                request,
                finish,
            } => self.worker_finish(run, request, finish),
            WorkerEvent::Phase { run, state } => self.worker_phase(run, state),
            WorkerEvent::Request { run, record } => {
                self.worker_request(run, record)
            }
            WorkerEvent::Usage {
                run,
                request,
                input,
                output,
            } => self.worker_usage(run, request, input, output),
            WorkerEvent::UsageDetails {
                run,
                request,
                usage,
            } => self.worker_usage_details(run, request, usage),
            WorkerEvent::Prepare {
                run,
                lease,
                model,
                thinking,
                catalog,
                reply,
            } => {
                self.worker_prepare(run, lease, model, thinking, catalog, reply)
            }
            WorkerEvent::RequestFailed {
                run,
                request,
                error,
            } => self.worker_request_failed(run, request, error),
            WorkerEvent::ExternalPrepare { run, reply } => {
                self.worker_external_prepare(run, reply)
            }
            WorkerEvent::ExternalAdmit { run, lease, reply } => {
                let result = self.admit_external_mail(run, lease);
                self.confirm(reply, result);
            }
            WorkerEvent::WindowContextBuilt {
                publication,
                cold,
                event,
            } => {
                let result =
                    self.session_of(publication.session).and_then(|session| {
                        if cold {
                            verify_prepared_publication(
                                session,
                                &publication,
                                true,
                            )
                        } else {
                            verify_window_publication(session, &publication)
                        }
                    });
                if let Err(error) = result {
                    if let WorkerEvent::ContextBuilt { reply, .. } = *event {
                        self.confirm(reply, Err(error));
                    }
                    return;
                }
                self.worker_context_built(*event);
            }
            WorkerEvent::CheckColdProjection {
                run,
                lease,
                cover,
                binding_revision,
                policy_revision,
                tools,
                selection,
                catalog,
                reply,
            } => {
                let result = (|| {
                    if let Some(error) = &self.storage_error {
                        return Err(error.clone());
                    }
                    self.prepare_context_built(
                        run,
                        policy_revision,
                        &tools,
                        &selection,
                    )?;
                    if self.snapshot.runs[&run].lease != lease
                        || self.controls[&run].stop.is_cancelled()
                    {
                        return Err(Error::Cancelled);
                    }
                    let agent = self.verify_context_tools(
                        run, catalog, &tools, &selection,
                    )?;
                    let session = self.verify_context_session(
                        run,
                        &agent,
                        cover.context_revision,
                        binding_revision,
                        cover.epoch,
                    )?;
                    let source = self.session_of(session)?;
                    if source.id != cover.session
                        || source.recovery.revision != cover.recovery_revision
                        || !cold_projection::eligible(source)
                        || self.confirmed_source_heads.get(&session)
                            != Some(&cover.end)
                        || !self
                            .all_collaboration_sources_visible(agent.id, source)
                    {
                        return Err(Error::Recovery(
                            RecoveryError::SourceChanged,
                        ));
                    }
                    verify_prepared_publication(
                        source,
                        &SourceWindowPublication {
                            session,
                            context_revision: cover.context_revision,
                            recovery_revision: cover.recovery_revision,
                            epoch: cover.epoch,
                            absolute_total: cover.end,
                            covers: vec![*cover],
                            sources: Vec::new(),
                            view: None,
                            entities: Vec::new(),
                        },
                        true,
                    )
                })();
                let _ = reply.send(result);
            }
            WorkerEvent::ContextBuilt { .. } => {
                self.worker_context_built(event)
            }
            WorkerEvent::Delta { run, text } => self.worker_delta(run, text),
            WorkerEvent::Messages { run, messages } => {
                self.worker_messages(run, messages)
            }
            WorkerEvent::Authorize {
                run,
                spec,
                call,
                approved,
                catalog,
                reply,
            } => {
                if self.needs_tool_preparation(&spec.name, &call.arguments) {
                    self.deferred_workers.push(WorkerEvent::Authorize {
                        run,
                        spec,
                        call,
                        approved,
                        catalog,
                        reply,
                    });
                } else {
                    let result =
                        self.authorize(run, spec, call, approved, catalog);
                    self.confirm(reply, result);
                }
            }
            WorkerEvent::ToolReturned {
                run,
                call,
                finished_ms,
            } => self.worker_tool_returned(run, call, finished_ms),
            WorkerEvent::ToolDone { run, call, result } => {
                self.worker_tool_done(run, call, result)
            }
            WorkerEvent::Summary {
                run,
                binding,
                summary,
                reply,
            } => self.worker_summary(run, binding, *summary, reply),
            WorkerEvent::SummaryCandidateBase {
                run,
                binding,
                previous_epoch,
                summary,
                reply,
            } => {
                let _ = reply.send(self.summary_candidate_base(
                    run,
                    &binding,
                    previous_epoch,
                    &summary,
                ));
            }
            WorkerEvent::SummaryFailed { error } => {
                self.snapshot
                    .notices
                    .push(format!("compression failed: {error}"));
                self.publish(EventKind::Changed);
            }
            WorkerEvent::Progress { run, call, text } => {
                self.worker_progress(run, call, text)
            }
            WorkerEvent::Done { run, result } => self.finish(run, result),
            WorkerEvent::CleanupFailed { run, error } => {
                if self.controls.contains_key(&run) {
                    self.cleanup_failures.entry(run).or_insert(error);
                }
            }
        }
    }

    /// 处理工具准入请求并回复预算裁决。
    fn worker_admit_tool(
        &mut self,
        run: Id,
        reply: oneshot::Sender<Result<()>>,
    ) {
        let result = self.admit_task_tool(run);
        self.confirm(reply, result);
    }

    /// 记录外部后端上报的远端事实。
    fn worker_remote_report(
        &mut self,
        run: Id,
        report: crate::components::execution::Report,
    ) {
        self.remote_report(run, report);
    }

    /// 核对资源确认边界并发起提问。
    fn worker_resource_question(
        &mut self,
        run: Id,
        spec: ToolSpec,
        call: ToolCall,
        reason: crate::resources::ResourceError,
        reply: oneshot::Sender<Result<Authorization>>,
    ) {
        let result = self.check_tool_authority(run, &spec).and_then(|()| {
            if call.name != spec.name
                || !matches!(
                    reason,
                    crate::resources::ResourceError::DiskLow
                        | crate::resources::ResourceError::ObservationUnknown
                )
            {
                return Err(Error::InvalidArguments("资源确认边界无效".into()));
            }
            let label = match reason {
                crate::resources::ResourceError::DiskLow => {
                    "文件系统可用空间低于保底"
                }
                _ => "平台容量观测能力缺失，实际可用空间未知",
            };
            self.interaction(
                run,
                InteractionKind::Question {
                    question: format!(
                        "资源准入：{label}。allow_once仅批准当前工具一次；\
                        recheck在清理后重新测量；deny拒绝。本次批准仍受角色、\
                        任务租约和工具代次约束"
                    ),
                    options: vec![
                        "allow_once".into(),
                        "recheck".into(),
                        "deny".into(),
                    ],
                },
            )
        });
        if result.is_ok()
            && let Some(tool) = self
                .snapshot
                .tools
                .iter_mut()
                .find(|tool| tool.run == run && tool.id == call.id)
        {
            tool.state = "awaiting_resource".into();
            // interaction 已发布提问，再发布以持久保存调用的等待状态。
            self.publish(EventKind::Changed);
        }
        self.confirm(reply, result);
    }

    /// 在 Run 身份仍匹配时记录资源观测。
    fn worker_resource_record(
        &mut self,
        status: Box<crate::resources::Status>,
        reply: oneshot::Sender<Result<()>>,
    ) {
        let run = status.owner.run;
        let valid = self.snapshot.runs.get(&run).is_some_and(|execution| {
            execution.agent == status.owner.agent
                && execution.task == status.owner.task
                && execution.lease == status.owner.lease
        });
        if !valid {
            let _ = reply.send(Err(Error::Cancelled));
        } else {
            self.snapshot.resources.insert(run, *status);
            self.publish(EventKind::Changed);
            self.confirm(reply, Ok(()));
        }
    }

    /// 将资源告警变化写入快照通知。
    fn worker_resource_notice(&mut self, run: Id, revision: u64, active: bool) {
        self.snapshot.notices.push(format!(
            "资源观测 Run {run} 修订 {revision}：{}",
            if active {
                "达到阈值，请清理或请求扩容"
            } else {
                "告警解除"
            }
        ));
        self.publish(EventKind::Changed);
    }

    /// 发布知识检索结果并回复提交状态。
    fn worker_knowledge(
        &mut self,
        publication: magumu_knowledge::Publication,
        reply: oneshot::Sender<Result<()>>,
    ) {
        let result = self.consume_knowledge(publication);
        self.confirm(reply, result);
    }

    /// 发布 Historian 分层并移除在途任务。
    fn worker_compartments(
        &mut self,
        session: Id,
        revision: u64,
        generation: u64,
        result: Result<Vec<Compartment>>,
    ) {
        let Some(job) = self.historians.remove(&session) else {
            return;
        };
        let result = result.and_then(|layers| {
            self.check_historian_publication(session, &job)?;
            self.publish_compartments(session, revision, generation, layers)
        });
        if let Err(error) = result {
            self.snapshot
                .notices
                .push(format!("Historian发布失败：{error}"));
        }
        self.publish(EventKind::Changed);
    }

    /// Check the original command's binding before accepting its candidate.
    fn check_historian_publication(
        &self,
        session: Id,
        job: &crate::coordinator::HistorianJob,
    ) -> Result<()> {
        if job.cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let agent = self.agent_of(job.agent)?;
        if agent.session != session {
            return Err(Error::Cancelled);
        }
        self.ensure_workspace_available(job.agent)?;
        for (expected, actual) in [
            (job.binding_revision, agent.revision),
            (job.policy_revision, self.snapshot.approval.revision),
        ] {
            if expected != actual {
                return Err(Error::Conflict { expected, actual });
            }
        }
        Ok(())
    }

    /// 记录模型终态并刷新恢复保护。
    fn worker_finish(
        &mut self,
        run: Id,
        request: crate::request_control::Identity,
        finish: ModelFinish,
    ) {
        if !self.valid_request(run, request) {
            return;
        }
        if finish.error().is_none()
            && let Some(execution) = self.snapshot.runs.get(&run)
            && request.index + 1 == execution.requests.len()
        {
            // 只有完整响应证明模型消费了恢复结果；传输失败/取消保留保护。
            let session =
                self.snapshot.subject(execution.agent).unwrap().session;
            if let Some(cached) = self
                .snapshot
                .sessions
                .get_mut(&session)
                .and_then(|session| session.recovery.materialized.as_mut())
            {
                cached.last_used_ms = crate::now_ms();
            }
            self.snapshot
                .sessions
                .get_mut(&session)
                .unwrap()
                .recovery
                .restored
                .clear();
        }
        if let Some(record) = self
            .snapshot
            .runs
            .get_mut(&run)
            .and_then(|run| run.requests.get_mut(request.index))
        {
            record.finish = Some(finish);
        }
        self.publish(EventKind::Changed);
    }

    /// 更新 Run 的执行阶段。
    fn worker_phase(&mut self, run: Id, state: RunState) {
        tracing::debug!(event="run_phase",run,state=?state,"执行阶段更新");
        if let Some(r) = self.snapshot.runs.get_mut(&run) {
            r.state = state;
        }
        self.publish(EventKind::Changed);
    }

    /// 追加本次请求的快照记录。
    fn worker_request(&mut self, run: Id, record: Box<RequestRecord>) {
        if let Some(r) = self.snapshot.runs.get_mut(&run) {
            r.requests.push(*record);
        }
        self.publish(EventKind::Changed);
    }

    /// 累加本次请求的 token 用量。
    fn worker_usage(
        &mut self,
        run: Id,
        identity: crate::request_control::Identity,
        input: u64,
        output: u64,
    ) {
        if !self.valid_request(run, identity) {
            return;
        }
        if let Some(r) = self.snapshot.runs.get_mut(&run) {
            r.input_tokens = r.input_tokens.saturating_add(input);
            r.output_tokens = r.output_tokens.saturating_add(output);
            if let Some(request) = r.requests.get_mut(identity.index) {
                // 旧增量事件也须留下本请求快照，随后绝对用量才能替换它。
                let usage = request.usage.get_or_insert(crate::ModelUsage {
                    input: 0,
                    output: 0,
                    cache_read: None,
                    cache_write: None,
                    reasoning: None,
                });
                usage.input = usage.input.saturating_add(input);
                usage.output = usage.output.saturating_add(output);
            }
        }
        self.publish(EventKind::Changed);
    }

    /// 以绝对快照替换最近请求的分项用量。
    fn worker_usage_details(
        &mut self,
        run: Id,
        identity: crate::request_control::Identity,
        usage: crate::ModelUsage,
    ) {
        if !self.valid_request(run, identity) {
            return;
        }
        if let Some(r) = self.snapshot.runs.get_mut(&run)
            && let Some(request) = r.requests.get_mut(identity.index)
        {
            // SSE用量是本次请求的绝对快照；重复或更新帧替换旧事实。
            let previous = request.usage.replace(usage.clone());
            r.input_tokens = r
                .input_tokens
                .saturating_sub(previous.as_ref().map_or(0, |u| u.input))
                .saturating_add(usage.input);
            r.output_tokens = r
                .output_tokens
                .saturating_sub(previous.as_ref().map_or(0, |u| u.output))
                .saturating_add(usage.output);
        }
        self.publish(EventKind::Changed);
    }

    /// 冻结模型请求前提并回复准备结果。
    fn worker_prepare(
        &mut self,
        run: Id,
        lease: u64,
        model: Option<String>,
        thinking: Option<Option<magumu_knowledge::Thinking>>,
        catalog: Vec<ToolSpec>,
        reply: oneshot::Sender<Result<Prepared>>,
    ) {
        if self
            .snapshot
            .runs
            .get(&run)
            .is_none_or(|r| r.lease != lease)
        {
            self.confirm(reply, Err(Error::Cancelled));
            return;
        }
        self.snapshot.catalog = catalog.clone();
        let result = self.prepare(run, catalog, model, thinking);
        self.confirm(reply, result);
    }

    /// 记录最近请求的失败事实。
    fn worker_request_failed(
        &mut self,
        run: Id,
        request: crate::request_control::Identity,
        error: Error,
    ) {
        if !self.valid_request(run, request) {
            return;
        }
        if let Some(record) = self
            .snapshot
            .runs
            .get_mut(&run)
            .and_then(|run| run.requests.get_mut(request.index))
        {
            record.failure = Some(error);
        }
        self.publish(EventKind::Changed);
    }

    /// 准备外部后端生成前提并回复结果。
    fn worker_external_prepare(
        &mut self,
        run: Id,
        reply: oneshot::Sender<Result<super::external::Preparation>>,
    ) {
        let result = self.prepare_external(run);
        self.confirm(reply, result);
    }

    /// 提交构建完成的上下文并复核冻结前提。
    fn worker_context_built(&mut self, event: WorkerEvent) {
        let WorkerEvent::ContextBuilt {
            catalog,
            tools,
            selection,
            materialization_epoch,
            materialization,
            run,
            revision,
            binding_revision,
            policy_revision,
            prompt,
            tokens,
            knowledge_visible,
            reply,
        } = event
        else {
            unreachable!("worker_context_built 只接受 ContextBuilt 事件");
        };
        let result = (|| {
            self.prepare_context_built(
                run,
                policy_revision,
                &tools,
                &selection,
            )?;
            let agent =
                self.verify_context_tools(run, catalog, &tools, &selection)?;
            let session = self.verify_context_session(
                run,
                &agent,
                revision,
                binding_revision,
                materialization_epoch,
            )?;
            self.commit_context_materialization(
                run,
                session,
                selection,
                materialization,
                tokens,
                &agent.model,
            )?;
            self.finish_context_built(run, prompt, knowledge_visible);
            Ok(())
        })();
        self.confirm(reply, result);
    }
    /// 校验策略修订、Run 归属与工具选择绑定。
    fn prepare_context_built(
        &mut self,
        run: Id,
        policy_revision: u64,
        tools: &[ToolSpec],
        selection: &crate::capability::Selection,
    ) -> Result<()> {
        self.check_btw_sources(run)?;
        if policy_revision != self.snapshot.approval.revision {
            return Err(Error::Conflict {
                expected: policy_revision,
                actual: self.snapshot.approval.revision,
            });
        }
        let r = self.snapshot.runs.get(&run).ok_or(Error::Interrupted)?;
        if r.tools.as_slice() != tools
            || self.controls[&run].selection != *selection
        {
            return Err(Error::Conflict {
                expected: 0,
                actual: 1,
            });
        }
        let task = self.snapshot.execution(r.task).ok_or(Error::Cancelled)?;
        if task.lease != r.lease || task.assigned != Some(r.agent) {
            return Err(Error::Cancelled);
        }
        if !self.snapshot.subagents.contains_key(&run) {
            self.check_agent(r.agent, r.task)?;
        }
        Ok(())
    }
    /// 复核能力代次与模型可见工具，返回本次冻结的 Agent。
    fn verify_context_tools(
        &mut self,
        run: Id,
        catalog: Vec<ToolSpec>,
        tools: &[ToolSpec],
        selection: &crate::capability::Selection,
    ) -> Result<Agent> {
        let r = self.snapshot.runs.get(&run).ok_or(Error::Interrupted)?;
        let task = self.snapshot.execution(r.task).ok_or(Error::Cancelled)?;
        let agent = self
            .snapshot
            .subject(r.agent)
            .ok_or(Error::Cancelled)?
            .clone();
        let role = self.role_of(&agent.role)?;
        let mut live = self.capabilities.resolve(role)?;
        let mut visible = self.context_tools(&agent, Some(task), catalog)?;
        visible.retain(|spec| {
            self.controls[&run]
                .generations
                .get(&spec.name)
                .is_none_or(|generation| *generation == spec.generation)
        });
        live.tools
            .retain(|tool| visible.iter().any(|spec| spec.name == tool.name));
        if live != *selection || visible.as_slice() != tools {
            return Err(Error::Conflict {
                expected: 0,
                actual: 1,
            });
        }
        Ok(agent)
    }
    /// 复核会话、绑定与物化代次后返回会话身份。
    fn verify_context_session(
        &mut self,
        run: Id,
        agent: &Agent,
        revision: u64,
        binding_revision: u64,
        materialization_epoch: u64,
    ) -> Result<Id> {
        let session = self.session_of(agent.session)?;
        if session.context_revision != revision
            || agent.revision != binding_revision
        {
            return Err(Error::Conflict {
                expected: revision,
                actual: session.context_revision,
            });
        }
        if session.recovery.materialization_epoch != materialization_epoch {
            return Err(Error::Conflict {
                expected: materialization_epoch,
                actual: session.recovery.materialization_epoch,
            });
        }
        if self.controls[&run].cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        Ok(agent.session)
    }
    /// 提交工具选择、物化候选与上下文用量统计。
    fn commit_context_materialization(
        &mut self,
        run: Id,
        session: Id,
        selection: crate::capability::Selection,
        materialization: Option<Box<ContextMaterialization>>,
        tokens: usize,
        model: &str,
    ) -> Result<()> {
        self.snapshot
            .sessions
            .get_mut(&session)
            .unwrap()
            .recovery
            .tool_selection = selection;
        let budget = self.builder(model).budget()?;
        let protection = self.projection_protection(model)?;
        if materialization.as_ref().is_some_and(|view| {
            view.reason != MaterializationReason::PrefixReplay
        }) {
            let state = self.snapshot.sessions.get_mut(&session).unwrap();
            let previous = state.recovery.revision;
            // 规则/模型/历史发布已要求改写前缀时，让pending回收
            // 共用这个边界；一旦可见性改变，拒绝旧候选并重建。
            if state.recovery.operations.iter().any(|operation| {
                matches!(operation.status, ProjectionStatus::Pending)
            }) {
                state.recovery.rebuild(
                    &state.messages,
                    state.messages.len(),
                    &protection,
                    true,
                    "materialization_boundary_after_journal_confirmation",
                );
            }
            if previous != state.recovery.revision {
                let expected = state.context_revision;
                state.context_revision = expected.saturating_add(1);
                return Err(Error::Conflict {
                    expected,
                    actual: state.context_revision,
                });
            }
        }
        let stats = &mut self
            .snapshot
            .sessions
            .get_mut(&session)
            .unwrap()
            .recovery
            .stats;
        stats.measured_input_tokens = tokens;
        stats.input_budget_tokens = budget;
        self.snapshot
            .sessions
            .get_mut(&session)
            .unwrap()
            .context_tokens = tokens;
        let state = &self.snapshot.sessions[&session];
        self.controls.get_mut(&run).unwrap().context_materialization =
            Some(crate::request_control::PendingContext {
                session,
                revision: state.context_revision,
                epoch: state.recovery.materialization_epoch,
                materialization,
            });
        Ok(())
    }
    /// 提交提示词与知识可见快照。
    fn finish_context_built(
        &mut self,
        run: Id,
        prompt: String,
        knowledge_visible: Vec<magumu_knowledge::Entry>,
    ) {
        self.snapshot.runs.get_mut(&run).unwrap().prompt = prompt;
        self.controls.get_mut(&run).unwrap().knowledge_visible =
            knowledge_visible;
    }

    /// 追加模型正文增量并发布事件。
    fn worker_delta(&mut self, run: Id, text: String) {
        if let Some(r) = self.snapshot.runs.get_mut(&run) {
            r.text.push_str(&text);
        }
        self.publish(EventKind::TextDelta { run, text });
    }

    /// 接受模型消息并写入时间与 Run 归属。
    fn worker_messages(&mut self, run: Id, messages: Vec<Message>) {
        if let Some(r) = self.snapshot.runs.get(&run) {
            let session = self.snapshot.subject(r.agent).unwrap().session;
            let s = self.snapshot.sessions.get_mut(&session).unwrap();
            // 时间只在原文接受边缘赋值，投影重放不能刷新它。
            let now = crate::now_ms();
            s.messages.extend(messages.into_iter().map(|mut message| {
                message.recorded_at_ms = Some(now);
                message.run.get_or_insert(run);
                message
            }));
            s.context_revision += 1;
        }
        self.publish(EventKind::Changed);
    }

    /// 处理工具授权请求并回复决定。
    async fn worker_authorize(
        &mut self,
        run: Id,
        spec: ToolSpec,
        call: ToolCall,
        approved: bool,
        catalog: Option<Vec<ToolSpec>>,
        reply: oneshot::Sender<Result<Authorization>>,
    ) {
        let result = self
            .authorize_prepared(run, spec, call, approved, catalog)
            .await;
        self.confirm(reply, result);
    }

    /// 原 Journal 屏障排空后执行异步生命周期准备，再沿原确认路径发布。
    pub(crate) async fn prepare_worker_authorizations(&mut self) {
        if !self.commits.is_empty() {
            return;
        }
        for event in std::mem::take(&mut self.deferred_workers) {
            match event {
                WorkerEvent::Authorize {
                    run,
                    spec,
                    call,
                    approved,
                    catalog,
                    reply,
                } => {
                    if self.client.application().cancellation().is_cancelled() {
                        let _ = reply.send(Err(Error::Cancelled));
                        continue;
                    }
                    self.worker_authorize(
                        run, spec, call, approved, catalog, reply,
                    )
                    .await;
                }
                event => self.worker(event),
            }
        }
    }

    /// 冻结实际返回时间；输出和终态等待整批完成事实提交。
    fn worker_tool_returned(
        &mut self,
        run: Id,
        call: String,
        finished_ms: u64,
    ) {
        let Some(tool) = self
            .snapshot
            .tools
            .iter_mut()
            .find(|tool| tool.run == run && tool.id == call)
        else {
            return;
        };
        if !matches!(
            tool.state.as_str(),
            "running" | "awaiting_approval" | "awaiting_resource"
        ) {
            return;
        }
        tool.finished_ms.get_or_insert(finished_ms);
        tool.state = "awaiting_batch".into();
        self.publish(EventKind::Changed);
    }

    /// 提交工具完成事实并恢复生成状态。
    fn worker_tool_done(
        &mut self,
        run: Id,
        call: ToolCall,
        result: Result<Value>,
    ) {
        // Run 记录随取消或恢复消失时，这条迟到的完成事实已无
        // 归属可写；记录错误并丢弃该事件，单写者继续运行。
        let Some(execution) = self.snapshot.runs.get(&run) else {
            return;
        };
        let (agent, task) = (execution.agent, execution.task);
        let generation = execution
            .tools
            .iter()
            .find(|tool| tool.name == call.name)
            .map_or(0, |tool| tool.generation);
        let tool = execution
            .tools
            .iter()
            .find(|spec| spec.name == call.name)
            .map(|spec| spec.name.clone())
            .unwrap_or_else(|| "<unregistered>".into());
        let progress = self
            .snapshot
            .tools
            .iter()
            .find(|t| t.run == run && t.id == call.id)
            .map(|t| t.progress.clone())
            .unwrap_or_default();
        let started_ms = self
            .snapshot
            .tools
            .iter()
            .find(|t| t.run == run && t.id == call.id)
            .map(|t| t.started_ms)
            .unwrap_or_else(crate::now_ms);
        let finished_ms = self
            .snapshot
            .tools
            .iter()
            .find(|tool| tool.run == run && tool.id == call.id)
            .and_then(|tool| tool.finished_ms)
            .unwrap_or_else(crate::now_ms);
        let elapsed_ms = finished_ms.saturating_sub(started_ms);
        let call_hash = super::worker::tool_timing::enabled().then(|| {
            super::worker::tool_timing::call_hash(agent, run, &call.id)
        });
        match &result {
            Ok(_) => {
                tracing::info!(
                    event = "tool_completed",
                    call_hash = call_hash.as_deref(),
                    run,
                    agent,
                    task,
                    tool,
                    elapsed_ms,
                    "工具完成"
                )
            }
            Err(error) => {
                tracing::warn!(
                    event = "tool_failed",
                    call_hash = call_hash.as_deref(),
                    run,
                    agent,
                    task,
                    tool,
                    elapsed_ms,
                    error_kind = error.kind(),
                    "工具失败"
                )
            }
        }
        let execution = ToolExecution {
            tool_session: Some(self.client.application().instance_id().into()),
            tool_generation: generation,
            approval: self.auto_grants.remove(&(run, call.id.clone())),
            id: call.id,
            run,
            agent,
            name: call.name,
            arguments: call.arguments,
            state: if result.is_ok() {
                "completed"
            } else if result == Err(Error::Cancelled) {
                "cancelled"
            } else {
                "failed"
            }
            .into(),
            output: result.clone().ok(),
            error: result.err(),
            progress,
            started_ms,
            finished_ms: Some(finished_ms),
        };
        if let Some(existing) = self
            .snapshot
            .tools
            .iter_mut()
            .find(|t| t.run == execution.run && t.id == execution.id)
        {
            *existing = execution;
        } else {
            self.snapshot.tools.push(execution);
        }
        self.snapshot.runs.get_mut(&run).unwrap().state = RunState::Generating;
        self.publish(EventKind::Changed);
    }

    /// 发布后将回执绑定到本次写入，拒绝也沿原事件顺序通知。
    fn worker_summary(
        &mut self,
        run: Id,
        binding: SummaryBinding,
        summary: Summary,
        reply: oneshot::Sender<Result<()>>,
    ) {
        let result = self.commit_summary(run, binding, summary);
        if let Err(error) = &result {
            let notice = match error {
                Error::ContextBudgetExceeded => concat!(
                    "compression candidate rejected by ",
                    "budget check; previous version retained"
                )
                .into(),
                _ => format!("Historian发布失败：{error}"),
            };
            self.snapshot.notices.push(notice);
        }
        self.publish(EventKind::Changed);
        self.confirm(reply, result);
    }

    fn summary_owner(
        &self,
        run: Id,
        binding: &SummaryBinding,
    ) -> Result<&Agent> {
        if let Some(error) = &self.storage_error {
            return Err(error.clone());
        }
        if self.stopping
            || self.client.application().cancellation().is_cancelled()
            || self.controls.get(&run).is_none_or(|c| {
                c.cancel.is_cancelled() || c.stop.is_cancelled()
            })
        {
            return Err(Error::Cancelled);
        }
        let record = self.snapshot.runs.get(&run).ok_or(Error::Cancelled)?;
        let task = self
            .snapshot
            .execution(record.task)
            .ok_or(Error::Cancelled)?;
        if record.lease != binding.lease
            || task.lease != binding.lease
            || task.assigned != Some(record.agent)
        {
            return Err(Error::Cancelled);
        }
        let agent = self
            .snapshot
            .subject(record.agent)
            .ok_or(Error::Cancelled)?;
        if agent.session != binding.session {
            return Err(Error::Protocol(
                "自动摘要的 Run 与会话绑定失配".into(),
            ));
        }
        self.check_btw_sources(run)?;
        if !self.snapshot.subagents.contains_key(&run) {
            self.check_agent(record.agent, record.task)?;
        }
        Ok(agent)
    }

    fn summary_candidate_base(
        &self,
        run: Id,
        binding: &SummaryBinding,
        previous_epoch: u64,
        summary: &Summary,
    ) -> Result<SummaryCandidateInput> {
        let agent = self.summary_owner(run, binding)?;
        let session = self.session_of(agent.session)?;
        for (expected, actual) in [
            (binding.revision, session.context_revision),
            (
                binding.historian_generation,
                session.recovery.historian_generation,
            ),
            (binding.binding_revision, agent.revision),
            (binding.policy_revision, self.snapshot.approval.revision),
        ] {
            if expected != actual {
                return Err(Error::Conflict { expected, actual });
            }
        }
        self.summary_model(run, agent.id, &binding.model)?;
        let replay_domain = self.replay_domain(&binding.model);
        // Both inputs fold from the epoch before the request published a
        // baseline; preflight never publishes its temporary materialization.
        if self.all_collaboration_sources_visible(agent.id, session)
            && let Some(window) = cold_fold::freeze_candidate(
                session,
                summary,
                previous_epoch,
                replay_domain.as_deref(),
            )?
        {
            return Ok(SummaryCandidateInput::Window(Box::new(window)));
        }
        let mut candidate = session.clone();
        self.collaboration_project(agent.id, &mut candidate);
        candidate.recovery.materialized = None;
        candidate.recovery.materialization_epoch = previous_epoch;
        Ok(SummaryCandidateInput::Full(Box::new(candidate)))
    }

    fn commit_summary(
        &mut self,
        run: Id,
        binding: SummaryBinding,
        summary: Summary,
    ) -> Result<()> {
        let agent = self.summary_owner(run, &binding)?;
        let session = self
            .snapshot
            .sessions
            .get(&binding.session)
            .ok_or_else(|| Error::Protocol("摘要对应的会话已消失".into()))?;
        for (expected, actual) in [
            (binding.revision, session.context_revision),
            (
                binding.historian_generation,
                session.recovery.historian_generation,
            ),
            (binding.binding_revision, agent.revision),
            (binding.policy_revision, self.snapshot.approval.revision),
        ] {
            if expected != actual {
                return Err(Error::Conflict { expected, actual });
            }
        }
        if session.messages.get(summary.start..summary.end).map(digest)
            != Some(summary.source_digest)
        {
            return Err(Error::Protocol(
                "自动摘要的来源范围或摘要指纹失配".into(),
            ));
        }
        if (summary.start..summary.end).any(|ordinal| {
            !self.collaboration_source_allowed(
                agent.id,
                binding.session,
                ordinal,
            )
        }) {
            return Err(Error::PermissionDenied("摘要来源当前不可见".into()));
        }
        let model = self.summary_model(run, agent.id, &binding.model)?;
        let publication = SummaryPublication::stage(session, summary)
            .map_err(|error| Error::Protocol(format!("{error:?}")))?;
        self.check_summary_budget(
            agent,
            session,
            &publication,
            &binding.model,
            model,
        )?;
        let revision = next_context_revision(session.context_revision)?;
        let session = self
            .snapshot
            .sessions
            .get_mut(&binding.session)
            .ok_or_else(|| Error::Protocol("摘要对应的会话已消失".into()))?;
        publication
            .apply(session)
            .map_err(|error| Error::Protocol(format!("{error:?}")))?;
        session.context_revision = revision;
        Ok(())
    }

    /// Install the validated multi-layer Historian candidate.
    fn install_context_candidate(
        &mut self,
        mut candidate: Session,
    ) -> Result<()> {
        candidate.context_revision =
            next_context_revision(candidate.context_revision)?;
        self.snapshot.sessions.insert(candidate.id, candidate);
        Ok(())
    }

    fn summary_model(
        &self,
        run: Id,
        agent: Id,
        alias: &str,
    ) -> Result<&dyn Model> {
        if !self.available_models.iter().any(|model| model == alias) {
            return Err(Error::Unknown(alias.into()));
        }
        if matches!(self.snapshot.runs[&run].subject, ExecutionSubject::Task(_))
        {
            self.task_model_ready(agent, Some(alias))?;
        }
        self.models
            .get(alias)
            .map(|model| model.as_ref())
            .ok_or_else(|| Error::Unknown(alias.into()))
    }

    fn check_summary_budget(
        &self,
        agent: &Agent,
        session: &Session,
        publication: &SummaryPublication,
        alias: &str,
        model: &dyn Model,
    ) -> Result<()> {
        let role = self.role_of(&agent.role)?;
        let visible = self
            .tools
            .snapshot()
            .into_iter()
            .filter(|spec| self.role_allows(role, &spec.name, &spec.permission))
            .collect::<Vec<_>>();
        let tools = magumu_tools_provider::object::project(&visible);
        let system = PromptInstructions::interactive(&role.system_prompt);
        let input = publication
            .project(session, &system, "", &tools)
            .map_err(|error| Error::Protocol(format!("{error:?}")))?;
        input.build(
            &self.builder(alias),
            &tools,
            &SummaryBudgetModel(model),
        )?;
        Ok(())
    }

    /// 追加工具进度增量并发布展示事件。
    fn worker_progress(&mut self, run: Id, call: String, text: String) {
        if let Some(tool) = self
            .snapshot
            .tools
            .iter_mut()
            .find(|t| t.run == run && t.id == call)
            && let Some(text) =
                super::progress::append(&mut tool.progress, text)
        {
            // 展示已饱和时没有新事实；完整stdout由工具结果路径保留。
            // 空发布会持续制造序号缺口恢复及整份Snapshot的重复遍历。
            self.publish(EventKind::ToolProgress { call, text });
        }
    }
    fn all_collaboration_sources_visible(
        &self,
        agent: Id,
        source: &Session,
    ) -> bool {
        let collaboration = &self.snapshot.collaboration;
        (collaboration.origins.is_empty() && collaboration.tasks.is_empty())
            || (0..source.messages.len()).all(|ordinal| {
                self.collaboration_source_allowed(agent, source.id, ordinal)
            })
    }

    fn replay_domain(&self, alias: &str) -> Option<String> {
        self.config.providers.iter().find_map(|provider| {
            let model = provider
                .models
                .iter()
                .find(|model| provider.model_id(model) == alias)?;
            Some(crate::model::replay_domain(
                &provider.adapter,
                &provider.name,
                &provider.endpoint,
                &model.model,
            ))
        })
    }

    fn prepare(
        &mut self,
        run: Id,
        catalog: Vec<ToolSpec>,
        model: Option<String>,
        thinking: Option<Option<magumu_knowledge::Thinking>>,
    ) -> Result<Prepared> {
        let record = self.snapshot.runs.get(&run).ok_or(Error::Cancelled)?;
        self.ensure_workspace_available(record.agent)?;
        self.deliver_interjections(run)?;
        self.prepare_mail(run)?;
        self.prepare_recovery(run)?;
        let r = self.snapshot.runs.get(&run).ok_or(Error::Cancelled)?;
        let a = self
            .snapshot
            .subject(r.agent)
            .ok_or(Error::Cancelled)?
            .clone();
        let model_name = model.as_deref().unwrap_or(&a.model);
        if matches!(r.subject, ExecutionSubject::Task(_)) {
            self.task_model_ready(a.id, Some(model_name))?;
        }
        let request_index = r.requests.len();
        let thinking = thinking.unwrap_or_else(|| {
            crate::thinking::effective(&self.snapshot, a.id)
        });
        if let Some(thinking) = &thinking {
            self.validate_thinking(model_name, thinking)?;
        }
        let task = self.snapshot.execution(r.task).ok_or(Error::Cancelled)?;
        if task.lease != r.lease || self.controls[&run].cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let role = self.role_of(&a.role)?.clone();
        if !self.models.contains_key(model_name) {
            return Err(Error::Unknown(model_name.into()));
        }
        let mut tools = self.context_tools(&a, Some(task), catalog)?;
        let mut selection = self.capabilities.resolve(&role)?;
        tools.retain(|spec| {
            self.controls[&run]
                .generations
                .get(&spec.name)
                .is_none_or(|generation| *generation == spec.generation)
        });
        selection.tools.retain(|selected| {
            tools.iter().any(|spec| spec.name == selected.name)
        });
        let system = self.managed_input_system(&a, model_name, &tools);
        let live = self.context_runtime(
            &a,
            self.snapshot.tasks.get(&r.task),
            Some(run),
        );
        let builder = self.builder(model_name);
        let source = self.session_of(a.session)?;
        let replay_domain = self.replay_domain(model_name);
        let durable = self.durable_history
            && !self.snapshot.subagents.contains_key(&run)
            && !source.recovery.project.id.is_empty();
        // Both window paths require the same live visibility check.
        let visibility = std::cell::OnceCell::new();
        let all_visible = || {
            *visibility.get_or_init(|| {
                self.all_collaboration_sources_visible(a.id, source)
            })
        };
        let mut window = if !builder.reclaim_opportunity(source)?
            && all_visible()
        {
            freeze_source_window(source, &builder, &system, &tools, model_name)?
        } else {
            None
        };
        let mut cold_fold = None;
        let mut confirmed_summary_slots = Vec::new();
        if window.is_none()
            && durable
            && all_visible()
            && let Some((selected, fold, archived)) = cold_fold::freeze(
                source,
                &builder,
                &system,
                &tools,
                model_name,
                replay_domain.as_deref(),
                self.confirmed_source_heads
                    .get(&source.id)
                    .copied()
                    .unwrap_or(0),
            )?
        {
            window = Some(selected);
            cold_fold = Some(fold);
            confirmed_summary_slots = archived;
        }
        let session_id = source.id;
        let context_revision = source.context_revision;
        // A valid replay window does not trigger automatic compression.
        // Plan the closed range only on the rebuild path that can use it.
        let frozen = if durable && (window.is_none() || cold_fold.is_some()) {
            let rejected_projection_bytes = if window.is_none() {
                let limit =
                    self.client.application().compute().max_payload_bytes();
                cold_fold::oversized_dense_projection(source, limit)
            } else {
                None
            };
            let cold_projection = if rejected_projection_bytes.is_some()
                && cold_projection::eligible(source)
                && self.confirmed_source_heads.get(&session_id)
                    == Some(&source.messages.len())
                && all_visible()
            {
                cold_fold::complete_cover(source)?.map(Box::new)
            } else {
                None
            };
            let (range, final_interrupted) =
                magumu_context::compression_range_with_boundary(
                    source,
                    |ordinal| {
                        self.collaboration_source_allowed(
                            a.id, source.id, ordinal,
                        )
                    },
                )
                .map_err(Error::Recovery)?;
            Some(FrozenSummaryView {
                confirmed_summary_slots,
                project: source.recovery.project.id.clone(),
                range,
                final_interrupted,
                absolute_total: source.messages.len(),
                rejected_projection_bytes,
                cold_projection,
                historian_generation: source.recovery.historian_generation,
            })
        } else {
            None
        };
        let session = if let Some(window) = window.as_mut() {
            window.recovery.tool_selection = selection.clone();
            None
        } else if frozen
            .as_ref()
            .is_some_and(|view| view.rejected_projection_bytes.is_some())
        {
            None
        } else {
            tracing::debug!(
                event = "context_full_rebuild_input",
                session = source.id
            );
            let mut full = source.clone();
            self.collaboration_project(a.id, &mut full);
            full.recovery.tool_selection = selection.clone();
            Some(full)
        };
        let cache_key = crate::prompt_cache_scope(
            &source.recovery.project.id,
            source.id,
            "conversation",
        );
        let output_limit = self.context_output_limit(model_name);
        let has_provider = self.config.providers.iter().any(|provider| {
            provider
                .models
                .iter()
                .any(|model| provider.model_id(model) == model_name)
        });
        let failover = if has_provider {
            crate::model_selection::failover::targets(
                &self.config.providers,
                model_name,
            )?
        } else {
            Vec::new()
        };
        let model_name = model_name.to_owned();
        let summary_models = self
            .config
            .summary
            .candidates(&a.model)
            .map_err(|error| Error::Configuration(error.to_string()))?
            .into_iter()
            .map(|model| {
                let builder = self.builder(&model);
                let limit = self.context_output_limit(&model);
                (model, builder, limit)
            })
            .collect();
        let summary_thinking = self.config.summary.thinking.clone();
        // If over budget, worker receives an uncompressed request only for
        // compression planning; it must prepare again after atomic summary.
        let messages =
            vec![Message::text("system", role.system_prompt.clone())];
        tracing::debug!(
            event = "model_request_prepared",
            run,
            agent = a.id,
            task = task.id,
            session = session_id,
            context_revision,
            tools = tools.len(),
            "模型请求元数据已就绪"
        );
        let r = self.snapshot.runs.get_mut(&run).unwrap();
        r.prompt = messages[0].content.clone();
        r.tools = tools.clone();
        r.steps += 1;
        r.state = RunState::Generating;
        self.controls.get_mut(&run).unwrap().selection = selection.clone();
        for spec in &tools {
            self.controls
                .get_mut(&run)
                .unwrap()
                .generations
                .insert(spec.name.clone(), spec.generation);
        }
        Ok(Prepared {
            role: a.role.clone(),
            replay_domain,
            failover,
            request_index,
            selection,
            summary_models,
            summary_thinking,
            compression_timeout: self
                .config
                .compression_timeout_ms
                .map(std::time::Duration::from_millis),
            context_usage: None,
            workspace: a.workspace.clone().into(),
            instructions: None,
            binding_revision: a.revision,
            policy_revision: self.snapshot.approval.revision,
            request: ModelRequest {
                audit: None,
                thinking,
                cache_key,
                messages,
                tools,
                output_limit,
            },
            frozen,
            session,
            window,
            cold_fold,
            builder,
            compress: false,
            over_budget: false,
            system,
            live,
            model_name,
        })
    }
    /// 候选在Actor外产生；原文revision/lease/预算全通过才单写者原子切换。
    pub(crate) fn publish_compartments(
        &mut self,
        id: Id,
        revision: u64,
        generation: u64,
        layers: Vec<Compartment>,
    ) -> Result<()> {
        if self.stopping
            || self.client.application().cancellation().is_cancelled()
        {
            return Err(Error::Cancelled);
        }
        let session =
            self.snapshot.sessions.get(&id).ok_or(Error::Cancelled)?;
        if session.context_revision != revision {
            return Err(Error::Conflict {
                expected: revision,
                actual: session.context_revision,
            });
        }
        let mut candidate = session.clone();
        synchronize(&mut candidate)
            .map_err(|error| Error::Protocol(format!("{error:?}")))?;
        candidate
            .recovery
            .publish_layers(&candidate.messages, revision, generation, layers)
            .map_err(|error| Error::Protocol(format!("{error:?}")))?;
        for summary in &mut candidate.summaries {
            summary.active = false;
        }
        let agent = self
            .snapshot
            .agents
            .values()
            .chain(self.snapshot.subagents.values().map(|d| &d.agent))
            .find(|agent| agent.session == id)
            .ok_or(Error::Cancelled)?;
        let protection = self.projection_protection(&agent.model)?;
        candidate.recovery.rebuild(
            &candidate.messages,
            candidate.messages.len(),
            &protection,
            true,
            "historian_publication",
        );
        self.builder(&agent.model).build(
            &candidate,
            &self.role_of(&agent.role)?.system_prompt,
            "",
            &[],
            self.models[&agent.model].as_ref(),
        )?;
        self.install_context_candidate(candidate)
    }
    /// 只有已确认原文才可进入回收重建；Prepare在提交泵排空前会延后。
    fn prepare_recovery(&mut self, run: Id) -> Result<()> {
        self.refresh_btw_sources(run)?;
        let execution = self.snapshot.runs.get(&run).ok_or(Error::Cancelled)?;
        if self
            .snapshot
            .execution(execution.task)
            .ok_or(Error::Cancelled)?
            .lease
            != execution.lease
            || self
                .controls
                .get(&run)
                .is_none_or(|control| control.cancel.is_cancelled())
        {
            return Err(Error::Cancelled);
        }
        let agent = self
            .snapshot
            .subject(
                self.snapshot.runs.get(&run).ok_or(Error::Cancelled)?.agent,
            )
            .ok_or(Error::Cancelled)?;
        let session = agent.session;
        let project = ProjectIdentity::session_workspace(&agent.workspace);
        let protection = self.projection_protection(&agent.model)?;
        let builder = self.builder(&agent.model);
        let session = self.snapshot.sessions.get_mut(&session).unwrap();
        if session.recovery.sources.is_empty()
            && session.recovery.project.id.is_empty()
        {
            session.recovery.project = project;
        }
        if let Some(runtime) = &self.knowledge {
            for entry in &session.recovery.sources {
                let source = runtime.source(&entry.reference)?;
                if runtime
                    .store
                    .source_deleted(&source)
                    .map_err(Error::Knowledge)?
                    && !session
                        .recovery
                        .deleted_sources
                        .contains(&entry.reference.message)
                {
                    session
                        .recovery
                        .deleted_sources
                        .push(entry.reference.message);
                }
            }
        }
        if !builder.reclaim_opportunity(session)?
            && source_window_cover(session)?.is_some()
        {
            magumu_context::register_appended_sources([session])
                .map_err(Error::Recovery)?;
            // pending 回收沿缓存稳定策略延后，已确认前缀保持不可变。
            self.publish(EventKind::Changed);
            return Ok(());
        }
        // TODO(source-window-rebuild)：首次登记及失效缓存的全集适配。
        synchronize(session)
            .map_err(|error| Error::Protocol(format!("{error:?}")))?;
        let reclaim_allowed = builder.reclaim_opportunity(session)?;
        session.recovery.rebuild(
            &session.messages,
            session.messages.len(),
            &protection,
            reclaim_allowed,
            if reclaim_allowed {
                "materialization_boundary_after_journal_confirmation"
            } else {
                "cache_stable_deferred_reclaim"
            },
        );
        if let Some(runtime) = &self.knowledge {
            runtime.ingest(&self.snapshot)?;
        }
        self.publish(EventKind::Changed);
        Ok(())
    }
    /// Prepare和Historian必须从同一配置及模型预算冻结保护策略。
    pub(super) fn projection_protection(
        &self,
        model: &str,
    ) -> Result<ProjectionProtection> {
        Ok(ProjectionProtection {
            recent_tokens: (self.builder(model).budget()? / 8).max(1024),
            tool_retention: self.config.tool_retention.clone(),
        })
    }
    fn finish(&mut self, run: Id, result: Result<()>) {
        let cleanup_error = self.cleanup_failures.get(&run).cloned();
        let result = cleanup_error.clone().map_or(result, Err);
        if let Some(subject) = self.snapshot.runs.get(&run).map(|run| run.agent)
            && let Some(error) = &cleanup_error
        {
            let closing = self
                .snapshot
                .agent_lifecycle
                .keys()
                .copied()
                .filter(|agent| self.lifecycle_owns_agent(*agent, subject))
                .collect::<Vec<_>>();
            for agent in closing {
                let lifecycle =
                    self.snapshot.agent_lifecycle.get_mut(&agent).unwrap();
                lifecycle.stage = AgentLifecycleStage::Execution;
                lifecycle.error.get_or_insert_with(|| error.clone());
            }
        }
        let children = self
            .snapshot
            .subagents
            .values()
            .filter(|d| d.parent_run == Some(run) && !d.drained)
            .map(|d| d.run)
            .collect::<Vec<_>>();
        if !children.is_empty() {
            for child in children {
                if let Some(control) = self.controls.get(&child) {
                    control.cancel.cancel();
                }
            }
            if let Some(control) = self.controls.get_mut(&run) {
                control.completion = Some(result);
            }
            return;
        }
        let Some(control) = self.controls.remove(&run) else {
            return;
        };
        self.settle_inputs(run);
        let completed = self.snapshot.runs.get(&run).is_some_and(|execution| {
            self.snapshot
                .tasks
                .get(&execution.task)
                .and_then(|task| task.completion.as_ref())
                .is_some_and(|completion| {
                    completion.run == run && completion.lease == execution.lease
                })
        });
        let result = if completed && matches!(result, Err(Error::Cancelled)) {
            Ok(())
        } else if control.cancel.is_cancelled()
            && !completed
            && matches!(result, Ok(()) | Err(Error::Cancelled))
        {
            Err(Error::Cancelled)
        } else {
            result
        };
        let r = self.snapshot.runs.get_mut(&run).unwrap();
        r.state = match &result {
            Ok(()) => RunState::Completed,
            Err(Error::Cancelled) => RunState::Cancelled,
            Err(_) => RunState::Failed,
        };
        r.error = result.clone().err();
        match &result {
            Ok(()) => tracing::info!(
                event = "run_completed",
                run,
                agent = r.agent,
                task = r.task,
                steps = r.steps,
                input_tokens = r.input_tokens,
                output_tokens = r.output_tokens,
                "执行完成，等待验收"
            ),
            Err(Error::Cancelled) => tracing::info!(
                event = "run_cancelled",
                run,
                agent = r.agent,
                task = r.task,
                "执行已取消或暂停"
            ),
            Err(error) => tracing::error!(
                event = "run_failed",
                run,
                agent = r.agent,
                task = r.task,
                error_kind = error.kind(),
                "执行失败"
            ),
        }
        let ordinary =
            matches!(r.subject, ExecutionSubject::ConversationTurn(_));
        let (agent, task, text) = (r.agent, r.task, r.text.clone());
        self.auto_grants.retain(|(owner, _), _| *owner != run);
        if let Some(owner) = self.snapshot.agents.get_mut(&agent) {
            owner.current = None;
        } else if let Some(domain) = self.snapshot.subagents.get_mut(&run) {
            domain.agent.current = None;
            domain.drained = true;
        }
        let t = self.snapshot.execution_mut(task).unwrap();
        // 用户取消优先于暂停、影子子图和停止理由的排空投影。
        let explicitly_cancelled = t.state == TaskState::Cancelling
            && !control.pause
            && control.handoff.is_none();
        t.result = Some(text);
        t.error = result.clone().err();
        t.revision += 1;
        t.state = if control.pause && !completed {
            TaskState::Paused
        } else {
            match result {
                Ok(()) if ordinary => TaskState::Completed,
                Ok(()) => TaskState::AwaitingReview,
                Err(Error::Cancelled) => TaskState::Cancelled,
                Err(_) => TaskState::Failed,
            }
        };
        if let Some(metadata) = self.snapshot.task_metadata(task)
            && !explicitly_cancelled
        {
            let state = if completed {
                None
            } else if metadata.paused {
                Some(TaskState::Paused)
            } else if !metadata.split_children.is_empty()
                && !metadata.integrating
            {
                Some(TaskState::Blocked)
            } else {
                metadata.stop.as_ref().map(|stop| {
                    if stop.blocked {
                        TaskState::Blocked
                    } else {
                        TaskState::Failed
                    }
                })
            };
            if let Some(state) = state {
                self.snapshot.execution_mut(task).unwrap().state = state;
                if self.snapshot.task_metadata(task).is_some_and(|m| {
                    !m.split_children.is_empty() && !m.integrating
                }) {
                    self.snapshot.execution_mut(task).unwrap().error = None;
                }
            }
        }
        self.finish_task_review(task, run);
        for i in self
            .snapshot
            .interactions
            .values_mut()
            .filter(|i| i.run == run && i.answer.is_none())
        {
            i.expired = true;
            self.answers.remove(&i.id);
            self.waiting_approvals.remove(&i.id);
        }
        if let Some(next) = control.handoff {
            let previous = self
                .snapshot
                .tasks
                .get(&task)
                .and_then(|task| task.result.clone())
                .unwrap_or_default();
            if let Some(session) =
                self.snapshot.agents.get(&next).map(|agent| agent.session)
            {
                let evidence = format!(
                    "Handoff evidence from agent {agent}, run {run}:\n\
                             {previous}\n\
                             Inspect original artifacts before assuming tool completion."
                );
                let mut message = Message::text("user", evidence);
                message.recorded_at_ms = Some(crate::now_ms());
                if let Some(session) = self.snapshot.sessions.get_mut(&session)
                {
                    session.messages.push(message);
                }
                self.assign_internal(task, next);
            } else {
                self.snapshot
                    .notices
                    .push(format!("交接目标 agent {next} 已消失"));
            }
        }
        if let Some(domain) = self.snapshot.subagents.get(&run) {
            let parent = domain.parent_run;
            if let Some(answer) = self.child_answers.remove(&run) {
                if let Some(execution) = self.snapshot.runs.get(&run) {
                    let value = crate::components::policy::Answer::Subagent {
                        run,
                        result: execution.text.clone(),
                        error: execution.error.clone(),
                    };
                    self.confirm_answer(answer, value);
                } else {
                    let _ = answer.send(Err(Error::Cancelled));
                }
            }
            if let Some(parent) = parent {
                let completed = self
                    .controls
                    .get_mut(&parent)
                    .and_then(|control| control.completion.take());
                if let Some(result) = completed {
                    self.finish(parent, result);
                }
            }
        }
        self.finish_btw(run);
        self.publish(EventKind::Changed);
    }
}

#[cfg(test)]
#[path = "source_window_tests.rs"]
mod source_window_tests;

#[cfg(test)]
#[path = "summary_commit_tests.rs"]
mod summary_commit_tests;
