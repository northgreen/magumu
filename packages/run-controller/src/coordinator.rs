//! agent业务状态的唯一写者，接收用户命令、Worker事实与Journal提交确认
//!
//! Worker在Actor之外等待模型和工具，不能让本循环等待会反向请求授权的服务。
//! 快照表示当前内存事实；命令/批准的成功确认仍须经过有序检查点落盘
use crate::components::coordinator::SnapshotReader;
use crate::declarations::AgentSettings;
use crate::knowledge::RetainedSources;
use crate::*;
use futures_util::future::LocalBoxFuture;
use magumu_session_api::components::withdrawn_draft::WithdrawnDraft;
pub use magumu_session_api::control::Client;
use magumu_session_api::control::ClientBackend;
use magumu_session_api::module_capabilities::coordinator::PromptTurn;
use magumu_session_api::{ConversationTurn, RuntimeOverview};
use std::collections::BTreeMap;
use tokio::sync::{broadcast, mpsc, oneshot, watch};
use tokio_util::sync::CancellationToken;

mod history_access;
pub(crate) mod snapshot_export;
#[path = "startup_hold.rs"]
mod startup_hold;
pub(crate) mod tui_run;
pub use startup_hold::{
    StartupHold, start_for_initialization, start_recovered_for_initialization,
};

pub(crate) enum Input {
    HistoryRead {
        request: magumu_session_api::history_access::HistoryReadCheck,
        reply: oneshot::Sender<
            Result<magumu_session_api::history_access::HistoryReadGrant>,
        >,
    },
    HistoryReadRange {
        grant: magumu_session_api::history_access::HistoryReadGrant,
        start: usize,
        count: usize,
        reply: oneshot::Sender<Result<Vec<SourceEntry>>>,
    },
    HistoryPresentations {
        request: magumu_session_api::history_access::HistoryReadCheck,
        reply: oneshot::Sender<
            Result<Vec<magumu_session_api::history::HistoryPresentation>>,
        >,
    },
    HistoryTool {
        request: magumu_session_api::history_access::HistoryToolLookup,
        reply: oneshot::Sender<
            Result<
                Option<magumu_session_api::history_access::HistoryToolRecord>,
            >,
        >,
    },
    HistoryToolPresentations {
        request: magumu_session_api::history_access::HistoryToolPresentations,
        reply: oneshot::Sender<
            Result<Vec<Option<magumu_session_api::history_access::HistoryToolPresentation>>>,
        >,
    },
    TaskExit {
        agent: Id,
        task: Id,
        run: Id,
        lease: u64,
        action: TaskExit,
        reply: oneshot::Sender<Result<TaskCompletion>>,
    },
    /// 只由 Worker 私有 Scope 导出的完成对象发送绑定身份。
    CompleteTask {
        agent: Id,
        task: Id,
        run: Id,
        lease: u64,
        summary: String,
        reply: oneshot::Sender<Result<TaskCompletion>>,
    },
    /// 每次真实生成的持久费用准入，回复只在 checkpoint 后交付。
    AdmitTaskModel {
        run: Id,
        input: u64,
        output: Option<usize>,
        retry: bool,
        reply: oneshot::Sender<Result<Option<usize>>>,
    },
    /// 写盘任务回报提交结果，故障会停止新工作而不报告假成功
    Checkpoint {
        sequence: u64,
        result: Result<()>,
    },
    Command(Command, oneshot::Sender<Result<Id>>),
    PreparedLua(Box<PreparedLua>),
    Snapshot(oneshot::Sender<Snapshot>),
    ExportSnapshot(oneshot::Sender<snapshot_export::ExportCapture>),
    TuiRefresh(oneshot::Sender<Snapshot>),
    TuiRun {
        sequence: u64,
        id: Id,
        reply: oneshot::Sender<Result<tui_run::RunCapture>>,
    },
    TuiMessages {
        sequence: u64,
        agent: Id,
        offset: usize,
        limit: usize,
        reply: oneshot::Sender<Result<Vec<Message>>>,
    },
    ConversationTurn(Id, oneshot::Sender<Option<ConversationTurn>>),
    /// 成功回执等待当前检查点，避免暴露未提交的撤回状态。
    WithdrawnDraft(Id, oneshot::Sender<Result<WithdrawnDraft>>),
    AcpPromptTurn {
        agent: Id,
        turn: Id,
        after: Option<u64>,
        reply: oneshot::Sender<Result<Option<PromptTurn>>>,
    },
    AcpAgentBusy(Id, oneshot::Sender<Option<bool>>),
    AcpDurableBarrier(oneshot::Sender<Result<()>>),
    StartupRoster(oneshot::Sender<StartupRoster>),
    /// 当前内存事件水位与集合长度，响应具有固定字段数。
    Overview(oneshot::Sender<RuntimeOverview>),
    /// core 目录已完成准备后的当前发布顺序；不改变在途 Run。
    ModelAvailability(Vec<String>),
    /// 宿主已完成启动准备，允许恢复队列进入调度。
    ReleaseStartup(oneshot::Sender<Result<()>>),
    /// 仅冻结读输入；投影在Actor外等待，不经过命令确认/检查点写入。
    Inspect {
        agent: Id,
        catalog: Vec<ToolSpec>,
        reply: oneshot::Sender<Result<crate::runner::InspectionSeed>>,
    },
    InspectRevision {
        agent: Id,
        catalog: Vec<ToolSpec>,
        reply: oneshot::Sender<
            Result<
                crate::runner::InspectionSeed<
                    crate::runner::InspectionRevision,
                >,
            >,
        >,
    },
    InspectRoles {
        request: magumu_session_api::role_inspection::RoleInspectionRequest,
        reply: oneshot::Sender<
            Result<magumu_session_api::role_inspection::RoleInspection>,
        >,
    },
    InspectTools {
        request: magumu_session_api::tool_inspection::ToolInspectionRequest,
        catalog: Vec<ToolSpec>,
        directory: crate::capability::inspection::FrozenDirectory,
        reply: oneshot::Sender<
            Result<magumu_session_api::tool_inspection::ToolInspection>,
        >,
    },
    /// 可信用户ctx边缘；不把此通道或principal暴露给模型/普通扩展。
    ContextTool {
        agent: Id,
        tool: ContextTool,
        arguments: serde_json::Value,
        reply: oneshot::Sender<Result<crate::runner::Authorization>>,
    },
    ConfirmSources(oneshot::Sender<Result<()>>),
    DurableSnapshot(oneshot::Sender<Result<Snapshot>>),
    DurableExportSnapshot(oneshot::Sender<Result<snapshot_export::ExportCapture>>),
    HistorianPrefix {
        ticket: crate::knowledge::HistorianTicket,
        reply: oneshot::Sender<Result<crate::knowledge::HistorianPrefix>>,
    },
    Worker(crate::runner::WorkerEvent),
    Stop(
        oneshot::Sender<Result<()>>,
        Option<composition_compat::GuestContext>,
    ),
}
pub(crate) struct PreparedLua {
    pub definition: LuaToolDefinition,
    pub compiled: magumu_tools_provider::hosting::Binding,
    pub reply: oneshot::Sender<Result<Id>>,
    pub origin: Option<(Id, ToolSpec, ToolCall)>,
}
/// 可信宿主启动使用的 Agent 名册，按活跃 Agent ID 升序排列。
#[derive(Debug, PartialEq, Eq)]
pub struct StartupRoster {
    /// 当前仍存在的 Agent，包含暂停调度的 Agent。
    pub agents: Vec<StartupAgent>,
    /// 是否保留过已销毁的 Agent，用于抑制默认 Agent 的创建。
    pub has_retired_agents: bool,
}

/// 启动模型恢复所需的单个 Agent 身份。
#[derive(Debug, PartialEq, Eq)]
pub struct StartupAgent {
    /// 活跃 Agent ID。
    pub id: Id,
    /// 当前模型别名。
    pub model: String,
    /// 是否使用完整的外部执行后端。
    pub has_backend: bool,
}

impl StartupRoster {
    fn project(snapshot: &Snapshot) -> Self {
        Self {
            agents: snapshot
                .agents
                .iter()
                .map(|(&id, agent)| StartupAgent {
                    id,
                    model: agent.model.clone(),
                    has_backend: agent.backend.is_some(),
                })
                .collect(),
            has_retired_agents: !snapshot.retired_agents.is_empty(),
        }
    }
}

/// 可信用户的有界命令客户端；模型不得任意生成此管理 API 的命令
#[derive(Clone)]
pub struct ActorClient {
    execution_domains: std::rc::Rc<std::cell::RefCell<BTreeMap<Id, usize>>>,
    execution_cursor: std::rc::Rc<std::cell::Cell<usize>>,
    pub(crate) snapshot_reader: std::rc::Rc<SnapshotReader>,
    cold_export: std::rc::Rc<std::cell::Cell<bool>>,
    cold_sessions: std::rc::Rc<std::cell::Cell<bool>>,
    capabilities: crate::capability::Directory,
    owns_host: bool,
    ready: watch::Receiver<Option<Result<()>>>,
    completion: watch::Receiver<Option<ActorCompletion>>,
    application: Application,
    pub(crate) tx: mpsc::Sender<Input>,
    events: broadcast::Sender<Event>,
}
impl ActorClient {
    /// Project a trusted session client without exposing runtime authority.
    pub fn public_client(&self) -> Client {
        Client::new(std::rc::Rc::new(self.clone()))
    }
    /// 首次执行按轮转分配，后续Run保持亲和，避免全局ID步长集中到单核。
    pub(crate) fn execution_domain(&self, agent: Id, count: usize) -> usize {
        let mut assignments = self.execution_domains.borrow_mut();
        assign_execution_domain(
            &mut assignments,
            &self.execution_cursor,
            agent,
            count,
        )
    }
    /// 临时子主体退出后释放亲和记录，长期Agent继续复用原域。
    pub(crate) fn release_execution_domain(&self, agent: Id) {
        self.execution_domains.borrow_mut().remove(&agent);
    }
    /// 原 Actor 的最终排空回执；None 表示尚未完成，失败保留原错误。
    /// 只观察真实 Run、Journal writer 与语言资源收尾，不提交关闭请求。
    pub fn shutdown_result(&self) -> Option<Result<()>> {
        self.completion
            .borrow()
            .as_ref()
            .map(|done| done.outcome.clone())
    }
    /// 可信宿主的候选发布权威；此句柄从未导出给模型或扩展组件。
    pub fn capabilities(&self) -> crate::capability::Directory {
        self.capabilities.clone()
    }
    pub(crate) async fn wait_ready(&self) -> Result<()> {
        let mut ready = self.ready.clone();
        loop {
            let state = ready.borrow().clone();
            if let Some(state) = state {
                return state;
            }
            ready.changed().await.map_err(|_| Error::Interrupted)?;
        }
    }
    /// 返回同一应用组合根，能力作用域和配额必须复用该实例
    pub fn application(&self) -> Application {
        self.application.clone()
    }
    /// 提交可信管理 command，成功确认等待相应 Journal 检查点
    ///
    /// 返回新实体/目标 ID，无实体命令为 0；过期 revision 为 Conflict
    /// 取消等待不撤销已接受命令，不能据此自动重放写入；Actor 消失为 Interrupted
    pub async fn command(&self, command: Command) -> Result<Id> {
        crate::components::coordinator::command(self, command).await
    }
    pub(crate) async fn raw_command(&self, command: Command) -> Result<Id> {
        crate::capability::service::snapshot(&self.application).await?;
        let available =
            crate::components::model_directory::snapshot(&self.application)
                .await?
                .into_iter()
                .map(|entry| entry.alias)
                .collect();
        self.tx
            .send(Input::ModelAvailability(available))
            .await
            .map_err(|_| Error::Interrupted)?;
        if let Command::CreateWorkspace { root, destination } = command {
            crate::components::workspace::create(
                &self.application,
                root,
                destination,
            )
            .await?;
            return Ok(0);
        }
        let (tx, rx) = oneshot::channel();
        if let Command::LoadLua(definition) = command {
            crate::tools::validate_spec(&definition.spec())?;
            let compiled = LuaTools::prepare(
                &self.application,
                &definition.spec(),
                definition.source.clone(),
            )
            .await?;
            self.tx
                .send(Input::PreparedLua(Box::new(PreparedLua {
                    definition,
                    compiled,
                    reply: tx,
                    origin: None,
                })))
                .await
                .map_err(|_| Error::Interrupted)?;
            return rx.await.map_err(|_| Error::Interrupted)?;
        }
        self.tx
            .send(Input::Command(command, tx))
            .await
            .map_err(|_| Error::Interrupted)?;
        rx.await.map_err(|_| Error::Interrupted)?
    }
    /// 读取单写者当前内存快照，不等待持久化；Actor 消失为 Interrupted
    pub async fn snapshot(&self) -> Result<Snapshot> {
        crate::components::coordinator::snapshot(self).await
    }
    /// 通过同一应用的协调器读取启动名册；Actor 通道关闭为 Interrupted。
    pub async fn startup_roster(&self) -> Result<StartupRoster> {
        crate::components::coordinator::startup_roster(self).await
    }
    pub(crate) async fn raw_startup_roster(&self) -> Result<StartupRoster> {
        let (reply, receiver) = oneshot::channel();
        self.tx
            .send(Input::StartupRoster(reply))
            .await
            .map_err(|_| Error::Interrupted)?;
        receiver.await.map_err(|_| Error::Interrupted)
    }
    /// 经 core 读取当前事件水位与计数；Actor 消失为 Interrupted。
    pub async fn overview(&self) -> Result<RuntimeOverview> {
        crate::components::coordinator::overview(self).await
    }
    /// 只读检视下一次统一上下文候选，不创建Run或执行摘要；未来ID明确未知。
    /// 临时正文最多2MiB；投影失败记录在 report.problem，旧请求保持原样。
    /// 未知目标或持续变化返回业务错误；报告包含私有提示词，不应写入诊断日志。
    pub async fn inspect_context(
        &self,
        input: ContextInspectionRequest,
    ) -> Result<ContextInspection> {
        crate::components::inspection::inspect(self, input).await
    }
    /// 检视组件内部通道，目录读取与异步投影不能在Actor内反向等待自己。
    pub(crate) async fn raw_inspection_seed(
        &self,
        agent: Id,
    ) -> Result<crate::runner::InspectionSeed> {
        crate::capability::service::snapshot(&self.application).await?;
        let catalog =
            crate::components::catalog::snapshot(&self.application).await?;
        let (reply, receiver) = oneshot::channel();
        self.tx
            .send(Input::Inspect {
                agent,
                catalog,
                reply,
            })
            .await
            .map_err(|_| Error::Interrupted)?;
        receiver.await.map_err(|_| Error::Interrupted)?
    }
    pub(crate) async fn raw_inspection_revision(
        &self,
        agent: Id,
    ) -> Result<crate::runner::InspectionSeed<crate::runner::InspectionRevision>>
    {
        crate::capability::service::snapshot(&self.application).await?;
        let catalog =
            crate::components::catalog::snapshot(&self.application).await?;
        let (reply, receiver) = oneshot::channel();
        self.tx
            .send(Input::InspectRevision {
                agent,
                catalog,
                reply,
            })
            .await
            .map_err(|_| Error::Interrupted)?;
        receiver.await.map_err(|_| Error::Interrupted)?
    }

    /// 查询全过程只使用已注册目录，复核异步间隔中的候选和代次变化。
    pub(crate) async fn raw_tool_inspection(
        &self,
        request: magumu_session_api::tool_inspection::ToolInspectionRequest,
    ) -> Result<magumu_session_api::tool_inspection::ToolInspection> {
        for _ in 0..3 {
            let directory = self.capabilities.freeze_inspection().await?;
            let catalog =
                crate::components::catalog::snapshot(&self.application).await?;
            let (reply, receiver) = oneshot::channel();
            self.tx
                .send(Input::InspectTools {
                    request: request.clone(),
                    catalog: catalog.clone(),
                    directory: directory.clone(),
                    reply,
                })
                .await
                .map_err(|_| Error::Interrupted)?;
            let result = receiver.await.map_err(|_| Error::Interrupted)?;
            if matches!(result, Err(Error::InvalidTransition(_))) {
                continue;
            }
            let report = result?;
            let after = self.capabilities.freeze_inspection().await?;
            let current =
                crate::components::catalog::snapshot(&self.application).await?;
            if directory.same(&after) && catalog == current {
                return Ok(report);
            }
        }
        Err(Error::InvalidTransition(
            "工具目录持续变化，请稍后重新检视".into(),
        ))
    }
    pub(crate) async fn raw_role_inspection(
        &self,
        request: magumu_session_api::role_inspection::RoleInspectionRequest,
    ) -> Result<magumu_session_api::role_inspection::RoleInspection> {
        let (reply, receiver) = oneshot::channel();
        self.tx
            .send(Input::InspectRoles { request, reply })
            .await
            .map_err(|_| Error::Interrupted)?;
        receiver.await.map_err(|_| Error::Interrupted)?
    }
    pub(crate) async fn raw_conversation_turn(
        &self,
        turn: Id,
    ) -> Result<ConversationTurn> {
        let (reply, receiver) = oneshot::channel();
        self.tx
            .send(Input::ConversationTurn(turn, reply))
            .await
            .map_err(|_| Error::Interrupted)?;
        receiver
            .await
            .map_err(|_| Error::Interrupted)?
            .ok_or(Error::Interrupted)
    }
    pub(crate) async fn raw_withdrawn_draft(
        &self,
        id: Id,
    ) -> Result<WithdrawnDraft> {
        let (reply, receiver) = oneshot::channel();
        self.tx
            .send(Input::WithdrawnDraft(id, reply))
            .await
            .map_err(|_| Error::Interrupted)?;
        receiver.await.map_err(|_| Error::Interrupted)?
    }
    pub(crate) async fn acp_prompt_turn(
        &self,
        agent: Id,
        turn: Id,
        after: Option<u64>,
    ) -> Result<Option<PromptTurn>> {
        let (reply, receiver) = oneshot::channel();
        self.tx
            .send(Input::AcpPromptTurn {
                agent,
                turn,
                after,
                reply,
            })
            .await
            .map_err(|_| Error::Interrupted)?;
        receiver.await.map_err(|_| Error::Interrupted)?
    }
    pub(crate) async fn acp_agent_busy(
        &self,
        agent: Id,
    ) -> Result<Option<bool>> {
        let (reply, receiver) = oneshot::channel();
        self.tx
            .send(Input::AcpAgentBusy(agent, reply))
            .await
            .map_err(|_| Error::Interrupted)?;
        receiver.await.map_err(|_| Error::Interrupted)
    }
    pub(crate) async fn acp_durable_barrier(&self) -> Result<()> {
        let (reply, receiver) = oneshot::channel();
        self.tx
            .send(Input::AcpDurableBarrier(reply))
            .await
            .map_err(|_| Error::Interrupted)?;
        receiver.await.map_err(|_| Error::Interrupted)?
    }
    pub(crate) async fn raw_overview(&self) -> Result<RuntimeOverview> {
        let (reply, receiver) = oneshot::channel();
        self.tx
            .send(Input::Overview(reply))
            .await
            .map_err(|_| Error::Interrupted)?;
        receiver.await.map_err(|_| Error::Interrupted)
    }
    pub(crate) async fn raw_snapshot(&self) -> Result<Snapshot> {
        crate::capability::service::snapshot(&self.application).await?;
        if !self.uses_cold_export() {
            return self.capture_snapshot(Input::Snapshot).await;
        }
        self.export_snapshot(|| self.capture_snapshot(Input::ExportSnapshot))
            .await
    }

    pub(crate) fn uses_cold_export(&self) -> bool {
        self.cold_export.get()
    }

    pub(crate) fn uses_cold_sessions(&self) -> bool {
        self.cold_sessions.get()
    }

    async fn export_snapshot(
        &self,
        capture: impl AsyncFnMut() -> Result<snapshot_export::ExportCapture>,
    ) -> Result<Snapshot> {
        let host = self
            .application
            .execution_handle()
            .map_err(|error| Error::Protocol(error.to_string()))?
            .local(self.application.executor());
        snapshot_export::read(&host, None, capture).await
    }

    pub(crate) async fn capture_snapshot<T>(
        &self,
        request: fn(oneshot::Sender<T>) -> Input,
    ) -> Result<T> {
        let (tx, rx) = oneshot::channel();
        self.tx
            .send(request(tx))
            .await
            .map_err(|_| Error::Interrupted)?;
        rx.await.map_err(|_| Error::Interrupted)
    }
    /// 维护与索引只摄取已落盘的不可变消息；不改变普通UI快照的低延迟合同。
    pub async fn durable_snapshot(&self) -> Result<Snapshot> {
        self.wait_ready().await?;
        crate::capability::service::snapshot(&self.application).await?;
        if !self.uses_cold_export() {
            return self.capture_snapshot(Input::DurableSnapshot).await?;
        }
        self.export_snapshot(async || {
            self.capture_snapshot(Input::DurableExportSnapshot).await?
        })
        .await
    }

    /// Capture confirmed Actor state for consumers that only use live owners.
    /// Retained sessions are hydrated only for explicit full exports.
    pub(crate) async fn durable_actor_snapshot(&self) -> Result<Snapshot> {
        self.wait_ready().await?;
        crate::capability::service::snapshot(&self.application).await?;
        self.capture_snapshot(Input::DurableSnapshot).await?
    }

    pub(crate) async fn durable_historian_prefix(
        &self,
        ticket: crate::knowledge::HistorianTicket,
    ) -> Result<crate::knowledge::HistorianPrefix> {
        self.wait_ready().await?;
        crate::capability::service::snapshot(&self.application).await?;
        let (reply, response) = oneshot::channel();
        self.tx
            .send(Input::HistorianPrefix { ticket, reply })
            .await
            .map_err(|_| Error::Interrupted)?;
        response.await.map_err(|_| Error::Interrupted)?
    }

    /// 先订阅再读取快照，丢弃 sequence 不大于快照的事件
    /// 有界接收器落后时必须重新取快照，不能忽略缺口而丢失业务事实
    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.events.subscribe()
    }
    /// 停止接收新执行，等待已接受 Run/检查点及组件清理结束
    ///
    /// 自有宿主同时关闭 Application；外部宿主仅停止自身服务
    /// 清理/落盘失败保留错误，不把异常终止伪装成正常 Closed
    pub async fn shutdown(&self) -> Result<()> {
        if self.application.cancellation().is_cancelled() {
            return if self.owns_host {
                self.application
                    .shutdown()
                    .await
                    .map_err(|error| Error::Protocol(error.to_string()))
            } else if let Some(owner) = self
                .application
                .provider(crate::components::coordinator::INTERFACE)
                .await
                .map_err(|error| Error::Protocol(error.to_string()))?
            {
                self.application
                    .retire(owner.fiber)
                    .await
                    .map_err(|error| Error::Protocol(error.to_string()))
            } else {
                Ok(())
            };
        }
        let result = self.raw_shutdown().await;
        if self.owns_host {
            result.and(
                self.application
                    .shutdown()
                    .await
                    .map_err(|error| Error::Protocol(error.to_string())),
            )
        } else {
            result
        }
    }
    pub(crate) async fn raw_shutdown(&self) -> Result<()> {
        self.raw_shutdown_in(None).await
    }
    pub(crate) async fn raw_shutdown_in(
        &self,
        context: Option<composition_compat::GuestContext>,
    ) -> Result<()> {
        self.snapshot_reader.close().await?;
        let (tx, rx) = oneshot::channel();
        self.tx
            .send(Input::Stop(tx, context))
            .await
            .map_err(|_| Error::Interrupted)?;
        rx.await.map_err(|_| Error::Interrupted)?
    }
}

/// Runtime owner and its independently typed consumer client.
pub struct StartedSession {
    /// Host-only authority, runtime channels and service ownership.
    pub runtime: ActorClient,
    /// Trusted consumer operations, free of runtime implementation types.
    pub client: Client,
}
impl StartedSession {
    fn new(runtime: ActorClient) -> Self {
        let client = runtime.public_client();
        Self { runtime, client }
    }
}

impl ClientBackend for ActorClient {
    fn application(&self) -> Application {
        ActorClient::application(self)
    }
    fn command(&self, command: Command) -> LocalBoxFuture<'_, Result<Id>> {
        Box::pin(ActorClient::command(self, command))
    }
    fn snapshot(&self) -> LocalBoxFuture<'_, Result<Snapshot>> {
        Box::pin(ActorClient::snapshot(self))
    }
    fn overview(&self) -> LocalBoxFuture<'_, Result<RuntimeOverview>> {
        Box::pin(ActorClient::overview(self))
    }
    fn durable_snapshot(&self) -> LocalBoxFuture<'_, Result<Snapshot>> {
        Box::pin(ActorClient::durable_snapshot(self))
    }
    fn subscribe(&self) -> broadcast::Receiver<Event> {
        ActorClient::subscribe(self)
    }
    fn inspect_context(
        &self,
        input: ContextInspectionRequest,
    ) -> LocalBoxFuture<'_, Result<ContextInspection>> {
        Box::pin(ActorClient::inspect_context(self, input))
    }
    fn context_tool(
        &self,
        agent: Id,
        tool: ContextTool,
        arguments: serde_json::Value,
    ) -> LocalBoxFuture<'_, Result<serde_json::Value>> {
        Box::pin(ActorClient::context_tool(self, agent, tool, arguments))
    }
    fn wait_ready(&self) -> LocalBoxFuture<'_, Result<()>> {
        Box::pin(ActorClient::wait_ready(self))
    }
    fn shutdown_result(&self) -> Option<Result<()>> {
        ActorClient::shutdown_result(self)
    }
    fn shutdown(&self) -> LocalBoxFuture<'_, Result<()>> {
        Box::pin(ActorClient::shutdown(self))
    }
}

fn assign_execution_domain(
    assignments: &mut BTreeMap<Id, usize>,
    cursor: &std::cell::Cell<usize>,
    agent: Id,
    count: usize,
) -> usize {
    if let Some(domain) = assignments.get(&agent) {
        return *domain;
    }
    let next = cursor.get() % count;
    cursor.set((next + 1) % count);
    assignments.insert(agent, next);
    next
}

#[cfg(test)]
#[path = "execution_placement_tests.rs"]
mod execution_placement_tests;
pub(crate) struct Control {
    /// 当前冻结请求包含的待交付邮件，由请求准入一次核销。
    pub mail: Vec<Id>,
    /// 准备完成的物化候选；请求准入后才进入会话快照。
    pub context_materialization: Option<crate::request_control::PendingContext>,
    /// 当前模型请求的独立取消登记，工具继续沿Run原信号。
    pub request: Option<crate::request_control::ActiveRequest>,
    /// 结束许可已签发，后到输入以新会话轮次排队。
    pub input_closed: bool,
    /// Run 结束后的终态结果；运行中为空。
    pub completion: Option<Result<()>>,
    /// Run已见工具身份，只允许同一generation继续出现，首次出现的新工具另行冻结。
    pub generations: BTreeMap<String, u64>,
    /// 本 Run 冻结的能力选择。
    pub selection: crate::capability::Selection,
    /// 硬取消信号；等待真实排空。
    pub cancel: CancellationToken,
    /// 温和停止只阻止下一请求，保留已接受工具的取消域。
    pub stop: CancellationToken,
    /// 暂停请求已接受，等待当前尝试收尾。
    pub pause: bool,
    /// 交接目标 agent；未请求交接时为空。
    pub handoff: Option<Id>,
    /// 当前请求实际投影中的知识版本；随Run释放，不写入业务Snapshot。
    pub knowledge_visible: Vec<magumu_knowledge::Entry>,
}
/// 生命周期命令名称及持久化确认的回复通道。
type LifecycleWaiter = (&'static str, oneshot::Sender<Result<Id>>);

pub(crate) struct Engine {
    /// Current discovery state of the automatic mail wake-up component.
    pub(crate) mail_trigger_active: bool,
    /// Whether confirmed source bodies are available through the Journal.
    pub(crate) durable_history: bool,
    pub(crate) retained_runs: Option<snapshot_export::RetainedRuns>,
    /// Absolute message counts after the last write admitted to the FIFO.
    pub(crate) queued_message_bases: Option<BTreeMap<Id, usize>>,
    /// Source counts after the last accepted write, including legacy gaps.
    pub(crate) queued_source_heads: BTreeMap<Id, usize>,
    pub(crate) confirmed_source_heads: BTreeMap<Id, usize>,
    pub(crate) agent_compression: BTreeMap<
        Id,
        crate::components::automatic_compression::AgentCompression,
    >,
    /// 宿主启动准备期间暂停任务、邮件及审查调度。
    pub startup_held: bool,
    /// 当前运行环境中由真实 Scope.close 报告的失败，按 Run 保留。
    pub cleanup_failures: BTreeMap<Id, Error>,
    pub lifecycle_waiters: BTreeMap<Id, Vec<LifecycleWaiter>>,
    /// 启动时解析的宿主指令准备能力，存在时后续准备必须成功。
    pub instructions_required: bool,
    pub instruction_releases: std::collections::BTreeSet<Id>,
    pub btw_pending: BTreeMap<Id, std::collections::VecDeque<String>>,
    pub btw_closing: std::collections::BTreeSet<Id>,
    /// 启动时冻结的运行时提示词与时间快照。
    pub runtime_prompt: crate::runtime_prompt::RuntimePrompt,
    /// 角色名到角色提示词指令的映射。
    pub role_prompts: BTreeMap<String, PromptInstructions>,
    /// 远端模型 ID 到稳定模型指令层的映射。
    pub model_prompts: BTreeMap<String, Vec<InstructionSection>>,
    /// 子 agent 回答等待者，按 Run ID 索引。
    pub child_answers: BTreeMap<
        Id,
        oneshot::Sender<Result<crate::components::policy::Answer>>,
    >,
    /// capability 目录与授权选择。
    pub capabilities: crate::capability::Directory,
    /// 可选的项目知识运行时。
    pub knowledge: Option<crate::knowledge::KnowledgeRuntime>,
    /// 显式Historian归Coordinator所有；关闭等待取消和作用域回收完成。
    pub historians: BTreeMap<Id, HistorianJob>,
    /// 已编译的自动批准匹配器。
    pub approval_matcher: crate::approval::ApprovalMatcher,
    /// 已编译的实时权限策略匹配器。
    pub permission_matcher: crate::permission::PolicyMatcher,
    /// 已记住的自动批准来源，按 agent 与工具键索引。
    pub auto_grants: BTreeMap<(Id, String), ApprovalSource>,
    /// 等待用户回答的授权问题，按请求 ID 索引。
    pub waiting_approvals: BTreeMap<Id, (ToolSpec, ToolCall)>,
    /// Journal 检查点写入通道。
    pub writer: Option<mpsc::UnboundedSender<crate::checkpoint::Write>>,
    /// 检查点写入任务；关闭时等待其结束。
    pub writer_task: Option<tokio::task::JoinHandle<()>>,
    /// 已提交但等待 Journal 确认的批次，按 sequence 索引。
    pub commits: BTreeMap<u64, crate::checkpoint::Batch>,
    /// 等待检查点排空后处理的 Worker 事件。
    pub deferred_workers: Vec<crate::runner::WorkerEvent>,
    /// 已发布 Closed 事件，等待最终收尾。
    pub finalizing: bool,
    /// 当前业务状态快照。
    pub snapshot: Snapshot,
    /// 启动时冻结的 agent 设置。
    pub config: AgentSettings,
    /// 模型服务注册表。
    pub models: Models,
    /// 当前可选择的模型名称列表。
    pub available_models: Vec<String>,
    /// 工具目录。
    pub tools: Tools,
    /// 业务检查点写入客户端；启动装配后设置。
    pub journal: Option<crate::components::journal::JournalClient>,
    /// 本轮待写入的发布序号；候选回滚按原长度截断。
    pub checkpoints: Vec<u64>,
    /// 当前快照对应的待发布事件。
    pub outgoing: Vec<Event>,
    /// 当前快照对应的持久化确认回调。
    pub confirmations: Vec<Box<dyn FnOnce(Option<Error>)>>,
    /// 公开客户端句柄。
    pub client: ActorClient,
    /// 事件广播发送端。
    pub events: broadcast::Sender<Event>,
    /// 活动 Run 的控制状态，按 Run ID 索引。
    pub controls: BTreeMap<Id, Control>,
    /// 等待用户回答的请求，按请求 ID 索引。
    pub answers: BTreeMap<
        Id,
        oneshot::Sender<Result<crate::components::policy::Answer>>,
    >,
    /// 已请求关闭，等待在途工作排空。
    pub stopping: bool,
    /// 等待关闭完成的应答端。
    pub stop_waiters: Vec<oneshot::Sender<Result<()>>>,
    /// Lua 工具宿主。
    pub lua: LuaTools,
    /// 当前动态工具注册回执，按工具名索引。
    pub registrations: BTreeMap<String, Registration>,
    /// 资源预算工具注册回执；保持存活以维持工具可用。
    pub _resource_registrations: Vec<Registration>,
    /// 首次持久化失败；设置后停止接受新工作。
    pub storage_error: Option<Error>,
}
pub(crate) struct HistorianJob {
    pub cancel: CancellationToken,
    pub agent: Id,
    pub binding_revision: u64,
    pub policy_revision: u64,
}
impl Drop for HistorianJob {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}
/// Start within LocalSet. The coordinator owns state; model/tool futures are
/// separate cooperative tasks and report facts back over a bounded channel.
pub fn start(
    config: AgentSettings,
    models: Models,
    tools: Tools,
    journal: Journal,
    snapshot: Snapshot,
) -> Result<StartedSession> {
    config.validate()?;
    start_host(
        Application::new(),
        true,
        config,
        models,
        tools,
        journal,
        snapshot,
    )
    .map(StartedSession::new)
}
/// 在已有 application 内启动单写者，复用模型/工具/Journal 和恢复快照
///
/// 必须在 LocalSet 内调用；配置/恢复校验失败同步返回错误，装配失败经 ready 传播
/// 返回 Client 不拥有外部宿主，关闭仅收尾自身服务，不关闭无关组件
pub fn start_in_application(
    application: Application,
    config: AgentSettings,
    models: Models,
    tools: Tools,
    journal: Journal,
    snapshot: Snapshot,
) -> Result<StartedSession> {
    config.validate()?;
    start_host(application, false, config, models, tools, journal, snapshot)
        .map(StartedSession::new)
}
/// 可信宿主显式选择知识库；原有程序内调用不隐式访问用户state。
pub fn start_with_knowledge(
    application: Application,
    config: AgentSettings,
    models: Models,
    tools: Tools,
    journal: Journal,
    snapshot: Snapshot,
    knowledge: crate::knowledge::KnowledgeRuntime,
) -> Result<StartedSession> {
    start_host_with_knowledge(
        application,
        false,
        config,
        models,
        tools,
        journal,
        snapshot,
        Some(knowledge),
    )
    .map(StartedSession::new)
}
fn start_host(
    application: Application,
    owns_host: bool,
    config: AgentSettings,
    models: Models,
    tools: Tools,
    journal: Journal,
    snapshot: Snapshot,
) -> Result<ActorClient> {
    start_host_with_knowledge(
        application,
        owns_host,
        config,
        models,
        tools,
        journal,
        snapshot,
        None,
    )
}
#[allow(clippy::too_many_arguments)]
fn start_host_with_knowledge(
    application: Application,
    owns_host: bool,
    config: AgentSettings,
    models: Models,
    tools: Tools,
    journal: Journal,
    snapshot: Snapshot,
    knowledge: Option<crate::knowledge::KnowledgeRuntime>,
) -> Result<ActorClient> {
    let host = prepare_host(
        application.clone(),
        owns_host,
        config,
        models,
        tools,
        snapshot.into(),
        knowledge,
    )?;
    let client = host.client.clone();
    tokio::task::spawn_local(run_host(application, host, journal));
    Ok(client)
}

/// 启动完成但尚未进入 Actor 循环的宿主句柄与 Engine。
struct PreparedHost {
    client: ActorClient,
    rx: mpsc::Receiver<Input>,
    ready: watch::Sender<Option<Result<()>>>,
    done: watch::Sender<Option<ActorCompletion>>,
    completion: watch::Receiver<Option<ActorCompletion>>,
    engine: Engine,
}

/// 客户端与 Actor 共用的命令通道和监视句柄。
struct ClientChannels {
    client: ActorClient,
    rx: mpsc::Receiver<Input>,
    ready: watch::Sender<Option<Result<()>>>,
    done: watch::Sender<Option<ActorCompletion>>,
    completion: watch::Receiver<Option<ActorCompletion>>,
    events: broadcast::Sender<Event>,
}

/// Engine 装配所需的启动输入。
struct EngineInput {
    application: Application,
    config: AgentSettings,
    snapshot: Snapshot,
    capabilities: crate::capability::Directory,
    models: Models,
    tools: Tools,
    knowledge: Option<crate::knowledge::KnowledgeRuntime>,
    client: ActorClient,
    events: broadcast::Sender<Event>,
    lua: LuaTools,
    registrations: BTreeMap<String, Registration>,
    resource_registrations: Vec<Registration>,
}

/// 校验配置与恢复快照，并解析启动使用的能力目录。
fn prepare_snapshot(
    application: &Application,
    config: &AgentSettings,
    tools: &Tools,
    snapshot: &mut Snapshot,
    knowledge: Option<&crate::knowledge::KnowledgeRuntime>,
    retained_runs: Option<&snapshot_export::RetainedRuns>,
) -> Result<crate::capability::Directory> {
    config.validate()?;
    snapshot.validate_domains()?;
    if let Some(runs) = retained_runs {
        crate::mailbox::validate_mail_with_request_counts(snapshot, |id| {
            runs.request_counts.get(&id).copied()
        })?;
    } else {
        crate::mailbox::validate_mail(snapshot)?;
    }
    tools.attach(application.clone())?;
    let capabilities = match &tools.capabilities {
        Some(directory) => directory.clone(),
        None => crate::capability::Directory::with_external(
            &config.capabilities,
            &config.external_capabilities,
        )?,
    };
    for role in &config.roles {
        capabilities.resolve(role)?;
    }
    capabilities.restore(&snapshot.capability_grants);
    if let Some(knowledge) = knowledge {
        *knowledge.capabilities.borrow_mut() = capabilities.clone();
    }
    if config
        .roles
        .iter()
        .any(|r| r.system_prompt.trim().is_empty())
    {
        return Err(Error::Configuration(
            "resolve prompt files with Config::load before starting".into(),
        ));
    }
    snapshot.roles.clear();
    for item in &mut snapshot.interjections {
        if !item.delivered {
            item.run = None;
        }
    }
    for role in &config.roles {
        snapshot.roles.insert(role.name.clone(), role.clone());
    }
    for dedicated in &snapshot.dedicated_roles {
        dedicated.role.validate()?;
        capabilities.resolve(&dedicated.role)?;
        if snapshot.roles.contains_key(&dedicated.role.name) {
            return Err(Error::Configuration(
                "专属角色与当前配置角色重名".into(),
            ));
        }
        snapshot
            .roles
            .insert(dedicated.role.name.clone(), dedicated.role.clone());
    }
    for (agent, grant) in &snapshot.created_agents {
        grant.ceiling.validate()?;
        if grant.creator >= *agent
            || snapshot.subject(grant.creator).is_none()
            || !snapshot.agents.contains_key(agent)
            || snapshot.execution(grant.source_execution).is_none()
        {
            return Err(Error::Configuration("创建授权来源缺失".into()));
        }
    }
    for agent in snapshot
        .agents
        .values()
        .chain(snapshot.retired_agents.values())
    {
        if !snapshot.roles.contains_key(&agent.role)
            || !snapshot.sessions.contains_key(&agent.session)
        {
            return Err(Error::Configuration(
                "recovered agent references missing role/session".into(),
            ));
        }
    }
    let subjects = snapshot.collaboration_role_subjects();
    snapshot.collaboration.sync_automatic_roles(&subjects)?;
    for task in snapshot.tasks.values() {
        if let Some(run) = snapshot
            .task_metadata
            .get(&task.id)
            .and_then(|metadata| metadata.delegated_from)
        {
            let source = snapshot.runs.get(&run).ok_or_else(|| {
                Error::Configuration("委派任务缺少来源Run".into())
            })?;
            if source.task >= task.id
                || snapshot.execution(source.task).is_none()
                || snapshot.subject(source.agent).is_none()
            {
                return Err(Error::Configuration(
                    "委派任务来源执行身份无效".into(),
                ));
            }
        }
        for (run, role) in &task.handoff_ceilings {
            role.validate()?;
            if snapshot.runs.get(run).is_none_or(|run| run.task != task.id) {
                return Err(Error::Configuration(
                    "交接权限域缺少来源Run".into(),
                ));
            }
        }
        if let Some(ceiling) = &task.ceiling {
            ceiling.validate()?;
        }
        if task
            .assigned
            .is_some_and(|id| snapshot.subject(id).is_none())
            || task
                .dependencies
                .iter()
                .any(|id| !snapshot.tasks.contains_key(id))
        {
            return Err(Error::Configuration(
                "recovered task has invalid references".into(),
            ));
        }
    }
    snapshot.validate_collaboration_tasks()?;
    snapshot.validate_collaboration_acknowledgements()?;
    snapshot.collaboration.validate_routes()?;
    for route in &snapshot.collaboration.routes {
        if let crate::collaboration::Principal::Agent { agent, run } =
            route.source
            && (snapshot
                .runs
                .get(&run)
                .is_none_or(|record| record.agent != agent)
                || snapshot.collaboration_cause(route.group, run)
                    != Some(route.message))
        {
            return Err(Error::Configuration(
                "路由决定缺少实际运行来源".into(),
            ));
        }
    }
    Ok(capabilities)
}

/// 创建客户端命令通道以及 Actor 就绪、完成监视。
fn create_client(
    application: &Application,
    owns_host: bool,
    capabilities: &crate::capability::Directory,
) -> ClientChannels {
    let (tx, rx) = mpsc::channel(128);
    let (events, _) = broadcast::channel(256);
    let (ready, readiness) = watch::channel(None);
    let (done, completion) = watch::channel(None);
    let client = ActorClient {
        execution_domains: Default::default(),
        execution_cursor: Default::default(),
        snapshot_reader: Default::default(),
        cold_export: Default::default(),
        cold_sessions: Default::default(),
        capabilities: capabilities.clone(),
        owns_host,
        ready: readiness,
        completion: completion.clone(),
        application: application.clone(),
        tx,
        events: events.clone(),
    };
    ClientChannels {
        client,
        rx,
        ready,
        done,
        completion,
        events,
    }
}

/// 把配置声明的 Lua 工具和模型默认值并入恢复快照。
fn merge_snapshot_config(snapshot: &mut Snapshot, config: &AgentSettings) {
    for definition in &config.lua_tools {
        snapshot.lua_tools.retain(|d| d.name != definition.name);
        snapshot.lua_tools.push(definition.clone());
    }
    snapshot.default_model = config.default_model.clone();
    snapshot.thinking = config.thinking.clone();
    snapshot.model_metadata = config.model_metadata.clone();
    snapshot.default_model_source = if config.default_model.is_some() {
        "configuration"
    } else {
        "declaration_order"
    }
    .into();
}

/// 用启动输入装配尚未启动的 Engine。
fn assemble_engine(input: EngineInput) -> Result<Engine> {
    let EngineInput {
        application,
        config,
        snapshot,
        capabilities,
        models,
        tools,
        knowledge,
        client,
        events,
        lua,
        registrations,
        resource_registrations,
    } = input;
    let engine = Engine {
        mail_trigger_active: false,
        durable_history: false,
        retained_runs: None,
        queued_message_bases: None,
        queued_source_heads: BTreeMap::new(),
        confirmed_source_heads: BTreeMap::new(),
        agent_compression: BTreeMap::new(),
        startup_held: false,
        instructions_required: false,
        instruction_releases: Default::default(),
        model_prompts: crate::runtime_prompt::model_layers(&config),
        runtime_prompt: crate::runtime_prompt::RuntimePrompt::at(
            config.runtime_time.unwrap_or(application.started_at()),
        ),
        role_prompts: snapshot
            .roles
            .iter()
            .map(|(name, role)| {
                (name.clone(), PromptInstructions::for_role(role))
            })
            .collect(),
        child_answers: BTreeMap::new(),
        btw_pending: BTreeMap::new(),
        btw_closing: Default::default(),
        capabilities,
        knowledge,
        historians: BTreeMap::new(),
        permission_matcher: crate::permission::PolicyMatcher::compile(
            &snapshot.approval,
            &config.permissions,
        )?,
        approval_matcher: crate::approval::ApprovalMatcher::compile(
            &snapshot.approval,
            &snapshot.agents,
        )?,
        auto_grants: BTreeMap::new(),
        lifecycle_waiters: BTreeMap::new(),
        cleanup_failures: BTreeMap::new(),
        waiting_approvals: BTreeMap::new(),
        writer: None,
        writer_task: None,
        commits: BTreeMap::new(),
        deferred_workers: vec![],
        finalizing: false,
        snapshot,
        config,
        models,
        available_models: vec![],
        tools,
        journal: None,
        checkpoints: vec![],
        outgoing: vec![],
        confirmations: vec![],
        client,
        events,
        controls: BTreeMap::new(),
        answers: BTreeMap::new(),
        stopping: false,
        stop_waiters: vec![],
        lua,
        registrations,
        _resource_registrations: resource_registrations,
        storage_error: None,
    };
    Ok(engine)
}

/// 校验启动输入、创建客户端通道并装配尚未启动的 Engine。
fn prepare_host(
    application: Application,
    owns_host: bool,
    config: AgentSettings,
    models: Models,
    tools: Tools,
    capture: snapshot_export::ExportCapture,
    knowledge: Option<crate::knowledge::KnowledgeRuntime>,
) -> Result<PreparedHost> {
    let snapshot_export::ExportCapture {
        mut snapshot,
        retained_runs,
    } = capture;
    let capabilities = prepare_snapshot(
        &application,
        &config,
        &tools,
        &mut snapshot,
        knowledge.as_ref(),
        retained_runs.as_ref(),
    )?;
    let ClientChannels {
        client,
        rx,
        ready,
        done,
        completion,
        events,
    } = create_client(&application, owns_host, &capabilities);
    let lua = LuaTools::in_application(application.clone())?;
    let registrations = BTreeMap::new();
    let resource_registrations = crate::resources::register(&tools, &client)?;
    merge_snapshot_config(&mut snapshot, &config);
    let mut engine = assemble_engine(EngineInput {
        application,
        config,
        snapshot,
        capabilities,
        models,
        tools,
        knowledge,
        client: client.clone(),
        events,
        lua,
        registrations,
        resource_registrations,
    })?;
    engine.retained_runs = retained_runs;
    Ok(PreparedHost {
        client,
        rx,
        ready,
        done,
        completion,
        engine,
    })
}

/// 启动应用并装配能力、Journal、模型与上下文等核心服务。
async fn start_core_services(
    engine: &mut Engine,
    application: &Application,
    journal: &mut Option<Journal>,
) -> Option<Error> {
    if let Err(error) = application.start().await {
        engine.storage_error = Some(Error::Protocol(error.to_string()));
        engine.stopping = true;
    }
    if !engine.stopping
        && let Err(error) = crate::capability::service::install(
            application,
            engine.capabilities.clone(),
        )
        .await
    {
        engine.storage_error = Some(error);
        engine.stopping = true;
    }
    if !engine.stopping {
        let pending = journal.take().expect("启动阶段只安装一次 Journal");
        match crate::components::journal::install(application, pending).await {
            Ok(journal) => engine.journal = Some(journal),
            Err(error) => {
                engine.storage_error = Some(error);
                engine.stopping = true;
            }
        }
    }
    if !engine.stopping
        && let Err(error) = crate::components::model_budget::install(
            application,
            engine.config.max_per_model,
        )
        .await
    {
        engine.storage_error = Some(error);
        engine.stopping = true;
    }
    if !engine.stopping {
        match crate::components::model::install(
            application,
            std::mem::take(&mut engine.models),
        )
        .await
        {
            Ok(models) => engine.models = models,
            Err(error) => {
                engine.storage_error = Some(error);
                engine.stopping = true;
            }
        }
    }
    if !engine.stopping
        && let Err(error) =
            crate::components::context::install(application).await
    {
        engine.storage_error = Some(error);
        engine.stopping = true;
    }
    if !engine.stopping
        && let Err(error) = crate::mailbox::trigger::install(application).await
    {
        engine.storage_error = Some(error);
        engine.stopping = true;
    }
    if !engine.stopping {
        match crate::components::model_directory::snapshot(application).await {
            Ok(entries) => {
                engine.update_model_availability(
                    entries.into_iter().map(|entry| entry.alias).collect(),
                );
            }
            Err(error) => {
                engine.storage_error = Some(error);
                engine.stopping = true;
            }
        }
    }
    if engine.stopping {
        engine.storage_error.clone()
    } else {
        None
    }
}

/// 注册工具与 Lua，装配工作区、资源及工具目录。
async fn start_tool_services(
    engine: &mut Engine,
    application: &Application,
) -> Option<Error> {
    if !engine.stopping
        && let Err(error) = engine.tools.ready().await
    {
        engine.storage_error = Some(error);
        engine.stopping = true;
    }
    if !engine.stopping {
        for definition in engine.snapshot.lua_tools.clone() {
            match engine
                .lua
                .register(&engine.tools, definition.spec(), definition.source)
                .await
            {
                Ok(registration) => {
                    engine.registrations.insert(definition.name, registration);
                }
                Err(error) => {
                    engine.storage_error = Some(error);
                    engine.stopping = true;
                    break;
                }
            }
        }
    }
    if !engine.stopping
        && let Err(error) =
            crate::components::workspace::install(application).await
    {
        engine.storage_error = Some(error);
        engine.stopping = true;
    }
    if !engine.stopping
        && let Err(error) = crate::resources::install(
            application,
            engine.config.resources.clone(),
        )
        .await
    {
        engine.storage_error = Some(error);
        engine.stopping = true;
    }
    if !engine.stopping
        && let Err(error) =
            crate::components::catalog::install(application).await
    {
        engine.storage_error = Some(error);
        engine.stopping = true;
    }
    if !engine.stopping {
        match crate::components::catalog::snapshot(application).await {
            Ok(catalog) => engine.snapshot.catalog = catalog,
            Err(error) => {
                engine.storage_error = Some(error);
                engine.stopping = true;
            }
        }
    }
    if engine.stopping {
        engine.storage_error.clone()
    } else {
        None
    }
}

/// 装配协调器与策略服务，并把完成监视交给宿主。
async fn start_coordinator_services(
    engine: &mut Engine,
    application: &Application,
    completion: watch::Receiver<Option<ActorCompletion>>,
) -> Option<Error> {
    if !engine.stopping {
        match crate::components::coordinator::install(
            application,
            engine.client.clone(),
            completion,
        )
        .await
        {
            Ok(context) => {
                if let Some(journal) = &engine.journal {
                    journal.bind(context);
                }
            }
            Err(error) => {
                engine.storage_error = Some(error);
                engine.stopping = true;
            }
        }
    }
    if !engine.stopping
        && let Err(error) = crate::components::policy::install(
            application,
            engine.client.clone(),
        )
        .await
    {
        engine.storage_error = Some(error);
        engine.stopping = true;
    }
    if engine.stopping {
        engine.storage_error.clone()
    } else {
        None
    }
}

/// 装配检视入口与检查点写者，并向客户端发布启动结果。
async fn finish_startup(
    engine: &mut Engine,
    application: &Application,
    retained: Option<RetainedSources>,
) -> Result<()> {
    if let Some(error) = engine.storage_error.clone() {
        return Err(error);
    }
    let closing = engine
        .snapshot
        .agent_lifecycle
        .keys()
        .copied()
        .collect::<Vec<_>>();
    let cleanup_faulted = if closing.is_empty() {
        false
    } else {
        application
            .runtime()
            .status()
            .await
            .map_err(|error| Error::Protocol(error.to_string()))?
            .fibers
            .iter()
            .any(|fiber| fiber.failed_effect.is_some())
    };
    for agent in closing {
        let lifecycle =
            engine.snapshot.agent_lifecycle.get_mut(&agent).unwrap();
        if lifecycle.stage == AgentLifecycleStage::Execution && !cleanup_faulted
        {
            // 新宿主的执行环境已重建，旧 Run 错误保留在历史记录中。
            lifecycle.error = None;
        }
        engine.quiesce_agent(agent)?;
    }
    engine.prepare_restored_instructions().await?;
    engine.restore_agent_compression().await?;
    crate::task_review::candidates::install(application).await?;
    crate::collaboration_engine::message_page::install(application).await?;
    crate::components::inspection::install(application, engine.client.clone())
        .await?;
    crate::components::tool_inspection::install(
        application,
        engine.client.clone(),
    )
    .await?;
    crate::components::role_inspection::install(
        application,
        engine.client.clone(),
    )
    .await?;
    crate::components::context_tools::install(
        application,
        engine.client.clone(),
    )
    .await?;
    if let Some(journal) = &engine.journal {
        let (writer, task) =
            crate::checkpoint::start(journal.clone(), engine.client.tx.clone());
        engine.writer = Some(writer);
        engine.writer_task = Some(task);
    }
    if let (Some(knowledge), Some(retained)) = (&engine.knowledge, retained) {
        knowledge.install_retained_sources(&engine.snapshot, retained);
        engine.enqueue_event(EventKind::Changed);
    } else {
        engine.publish(EventKind::Changed);
    }
    engine.persist();
    engine.storage_error.clone().map_or(Ok(()), Err)
}

async fn prepare_retained_sources(
    engine: &Engine,
    journal: Journal,
    cancel: CancellationToken,
) -> Result<(Journal, Option<RetainedSources>)> {
    let Some(knowledge) = &engine.knowledge else {
        return Ok((journal, None));
    };
    if journal.retained_sessions().is_empty() {
        return Ok((journal, None));
    }
    if cancel.is_cancelled() {
        return Err(Error::Interrupted);
    }
    let candidates = knowledge.retained_source_candidates(&engine.snapshot);
    if candidates.is_empty() {
        return Ok((journal, Some(RetainedSources::default())));
    }
    let origins: Vec<_> = engine
        .snapshot
        .collaboration
        .origins
        .iter()
        .map(|origin| (origin.session, origin.ordinal))
        .collect();
    // 工作线程持有 Journal 独占锁；取消后也要等它退出再返回。
    let (journal, proofs) = tokio::task::spawn_blocking(move || {
        let proofs = RetainedSources::read(&journal, candidates, &origins);
        (journal, proofs)
    })
    .await
    .map_err(|error| Error::Io(format!("保留来源读取任务失败：{error}")))?;
    if cancel.is_cancelled() {
        return Err(Error::Interrupted);
    }
    let proofs = proofs.map_err(|error| {
        Error::Io(format!("Journal保留来源元数据读取失败：{error}"))
    })?;
    Ok((journal, Some(proofs)))
}

/// 按依赖顺序装配启动服务，保留首次启动错误。
async fn start_components(
    engine: &mut Engine,
    application: &Application,
    journal: Journal,
    completion: watch::Receiver<Option<ActorCompletion>>,
) -> Result<()> {
    engine.durable_history = journal.path().is_some();
    let cold_sessions = !journal.retained_sessions().is_empty();
    engine.client.cold_sessions.set(cold_sessions);
    engine
        .client
        .cold_export
        .set(cold_sessions || engine.retained_runs.is_some());
    let (journal, retained) =
        prepare_retained_sources(engine, journal, application.cancellation())
            .await?;
    let mut journal = Some(journal);
    let core = start_core_services(engine, application, &mut journal).await;
    if let Some(error) = core {
        return Err(error);
    }
    if let Some(error) = start_tool_services(engine, application).await {
        return Err(error);
    }
    if let Some(error) =
        start_coordinator_services(engine, application, completion).await
    {
        return Err(error);
    }
    finish_startup(engine, application, retained).await
}

/// 下一次循环输入或终止信号。
#[allow(clippy::large_enum_variant)]
enum NextInput {
    Input(Input),
    Cancelled,
    Closed,
}

/// 等待下一条命令、Worker 事实或根取消通知。
async fn next_input(
    rx: &mut mpsc::Receiver<Input>,
    root_cancel: &CancellationToken,
    root_seen: &mut bool,
) -> NextInput {
    tokio::select! {
        input = rx.recv() => match input {
            Some(input) => NextInput::Input(input),
            None => NextInput::Closed,
        },
        _ = root_cancel.cancelled(), if !*root_seen => {
            *root_seen = true;
            NextInput::Cancelled
        }
    }
}

/// 复核并提交模型侧准备好的 Lua 工具。
async fn handle_prepared_lua(
    engine: &mut Engine,
    application: &Application,
    prepared: Box<PreparedLua>,
) {
    let PreparedLua {
        definition,
        compiled,
        reply,
        origin,
    } = *prepared;
    let refreshed = crate::capability::service::snapshot(application).await;
    let authority = refreshed.and_then(|_| {
        origin.map_or(Ok(()), |(run, spec, call)| {
            engine.recheck_permission(run, &spec, &call)
        })
    });
    let result = if engine.stopping {
        Err(Error::Interrupted)
    } else if let Err(error) = authority {
        Err(error)
    } else if !engine.admits(&Command::LoadLua(definition.clone())) {
        Err(Error::Protocol("Journal提交积压，暂不接受新增工作".into()))
    } else {
        engine
            .lua
            .register_prepared(&engine.tools, definition.spec(), compiled)
            .map(|registration| {
                engine
                    .registrations
                    .insert(definition.name.clone(), registration);
                engine
                    .snapshot
                    .lua_tools
                    .retain(|old| old.name != definition.name);
                engine.snapshot.lua_tools.push(definition);
                engine.publish(EventKind::Changed);
                0
            })
    };
    engine.confirm_command("LoadLua", reply, result);
}

/// 检查准入后提交一条可信管理命令。
async fn handle_command(
    engine: &mut Engine,
    command: Command,
    reply: oneshot::Sender<Result<Id>>,
) {
    if !engine.stopping
        && engine.admits(&command)
        && let Some((agent, operation)) = Engine::lifecycle_command(&command)
    {
        let kind = command.kind();
        match engine.begin_agent_lifecycle(agent, operation) {
            Ok(true) => {
                engine
                    .lifecycle_waiters
                    .entry(agent)
                    .or_default()
                    .push((kind, reply));
            }
            result => {
                engine.confirm_command(kind, reply, result.map(|_| agent))
            }
        }
        return;
    }
    let kind = command.kind();
    let result = if engine.stopping {
        Err(Error::Interrupted)
    } else if !engine.admits(&command) {
        Err(Error::Protocol("Journal提交积压，暂不接受新增工作".into()))
    } else {
        engine.prepared_command(command).await
    };
    let result = engine.storage_error.clone().map_or(result, Err);
    engine.confirm_command(kind, reply, result);
}

/// 只读取单写者的标量与集合长度，正文和目录均保持原位。
fn handle_overview(engine: &Engine, reply: oneshot::Sender<RuntimeOverview>) {
    let snapshot = &engine.snapshot;
    let _ = reply.send(RuntimeOverview {
        sequence: snapshot.sequence,
        next_id: snapshot.next_id,
        agents: snapshot.agents.len() as u64,
        sessions: snapshot.sessions.len() as u64,
        tasks: snapshot.tasks.len() as u64,
        turns: snapshot.turns.len() as u64,
        runs: snapshot.runs.len() as u64,
        interactions: snapshot.interactions.len() as u64,
        mail: snapshot.mail.len() as u64,
        tools: snapshot.tools.len() as u64,
        notices: snapshot.notices.len() as u64,
        active_runs: engine.controls.len() as u64,
    });
}

/// 刷新工具选择和 Lua 组件状态后返回内存快照。
async fn read_snapshot(engine: &mut Engine, display_only: bool) -> Snapshot {
    engine.snapshot.tool_selections = engine
        .snapshot
        .roles
        .iter()
        .map(|(name, role)| {
            (
                name.clone(),
                engine.capabilities.resolve(role).unwrap_or_default(),
            )
        })
        .collect();
    if let Ok(components) = engine.lua.status().await {
        engine.snapshot.components = components;
    }
    if display_only {
        tui_refresh::project(
            &mut engine.snapshot,
            &engine.confirmed_source_heads,
        )
    } else {
        engine.snapshot.clone()
    }
}

#[path = "coordinator/tui_refresh.rs"]
mod tui_refresh;

/// 停止接收新工作并取消现存 Run、Historian 的等待。
fn begin_shutdown(
    engine: &mut Engine,
    reply: oneshot::Sender<Result<()>>,
    context: Option<composition_compat::GuestContext>,
) {
    if let Some(context) = context
        && let Some(journal) = &engine.journal
    {
        journal.bind(context);
    }
    tracing::info!(
        event = "shutdown_requested",
        active_runs = engine.controls.len(),
        "正在关闭协调器"
    );
    engine.stopping = true;
    engine.stop_waiters.push(reply);
    for job in engine.historians.values() {
        job.cancel.cancel();
    }
    for control in engine.controls.values_mut() {
        control.pause = false;
        control.handoff = None;
        control.cancel.cancel();
    }
}

/// 分派一条已接收的 Actor 输入。
async fn dispatch_input(
    engine: &mut Engine,
    application: &Application,
    input: Input,
) {
    match input {
        Input::TaskExit {
            agent,
            task,
            run,
            lease,
            action,
            reply,
        } => {
            let result = engine.task_exit(agent, task, run, lease, action);
            engine.confirm(reply, result);
        }
        Input::CompleteTask {
            agent,
            task,
            run,
            lease,
            summary,
            reply,
        } => {
            let result = engine.complete_task(agent, task, run, lease, summary);
            engine.confirm(reply, result);
        }
        Input::AdmitTaskModel {
            run,
            input,
            output,
            retry,
            reply,
        } => {
            let result = engine.admit_task_model(run, input, output, retry);
            engine.confirm(reply, result);
        }
        Input::PreparedLua(prepared) => {
            handle_prepared_lua(engine, application, prepared).await;
        }
        Input::Command(command, reply) => {
            handle_command(engine, command, reply).await;
        }
        Input::ModelAvailability(available) => {
            engine.update_model_availability(available);
        }
        Input::ReleaseStartup(reply) => {
            engine.release_startup(reply);
        }
        Input::Snapshot(reply) => {
            let _ = reply.send(read_snapshot(engine, false).await);
        }
        Input::ExportSnapshot(reply) => {
            let snapshot = read_snapshot(engine, false).await;
            let _ = reply.send(engine.capture_export(snapshot));
        }
        Input::TuiRefresh(reply) => {
            let _ = reply.send(read_snapshot(engine, true).await);
        }
        Input::TuiRun {
            sequence,
            id,
            reply,
        } => {
            let _ = reply.send(tui_run::capture(
                &engine.snapshot,
                engine.retained_runs.as_ref(),
                sequence,
                id,
            ));
        }
        Input::TuiMessages {
            sequence,
            agent,
            offset,
            limit,
            reply,
        } => {
            let _ = reply.send(tui_refresh::messages(
                &engine.snapshot,
                sequence,
                agent,
                offset,
                limit,
                engine.client.application().compute().max_payload_bytes(),
            ));
        }
        Input::StartupRoster(reply) => {
            let _ = reply.send(StartupRoster::project(&engine.snapshot));
        }
        Input::Overview(reply) => handle_overview(engine, reply),
        Input::ConversationTurn(turn, reply) => {
            let _ = reply.send(engine.snapshot.turns.get(&turn).cloned());
        }
        Input::WithdrawnDraft(id, reply) => match engine.withdrawn_draft(id) {
            Ok(draft) => engine.confirm(reply, Ok(draft)),
            Err(error) => {
                let _ = reply.send(Err(error));
            }
        },
        Input::AcpPromptTurn {
            agent,
            turn,
            after,
            reply,
        } => {
            let _ = reply.send(
                crate::module_capabilities::coordinator::project_prompt_turn(
                    &engine.snapshot,
                    agent,
                    turn,
                    after,
                ),
            );
        }
        Input::AcpAgentBusy(agent, reply) => {
            let current = engine.snapshot.agents.get(&agent);
            let _ = reply.send(current.map(|agent| agent.current.is_some()));
        }
        Input::AcpDurableBarrier(reply) => engine.confirm(reply, Ok(())),
        Input::HistoryRead { request, reply } => {
            let _ = reply.send(engine.history_read_grant(&request));
        }
        Input::HistoryReadRange {
            grant,
            start,
            count,
            reply,
        } => {
            let _ = reply.send(engine.history_read_range(grant, start, count));
        }
        Input::HistoryPresentations { request, reply } => {
            let _ = reply.send(engine.history_presentations(&request));
        }
        Input::HistoryTool { request, reply } => {
            let _ = reply.send(engine.history_tool_record(request));
        }
        Input::HistoryToolPresentations { request, reply } => {
            let _ = reply.send(engine.history_tool_presentations(request));
        }
        Input::Inspect {
            agent,
            catalog,
            reply,
        } => {
            let _ = reply.send(engine.inspection_seed(
                agent,
                catalog,
                Session::clone,
            ));
        }
        Input::InspectRevision {
            agent,
            catalog,
            reply,
        } => {
            let check_tombstones = engine.knowledge.is_some();
            let result = engine.inspection_seed(agent, catalog, |session| {
                crate::runner::InspectionRevision::capture(
                    session,
                    check_tombstones,
                )
            });
            let _ = reply.send(result);
        }
        Input::InspectRoles { request, reply } => {
            let _ = reply.send(engine.inspect_roles(request));
        }
        Input::InspectTools {
            request,
            catalog,
            directory,
            reply,
        } => {
            let _ =
                reply.send(engine.inspect_tools(request, catalog, &directory));
        }
        Input::ContextTool {
            agent,
            tool,
            arguments,
            reply,
        } => {
            let result = engine.user_context_tool(agent, tool, arguments).await;
            engine.confirm(reply, result);
        }
        Input::ConfirmSources(reply) => {
            let result = engine.synchronize_sources();
            engine.confirm(reply, result);
        }
        Input::DurableSnapshot(reply) => {
            let result = engine.synchronize_sources();
            let result = result.map(|()| engine.snapshot.clone());
            engine.confirm(reply, result);
        }
        Input::DurableExportSnapshot(reply) => {
            let result = engine
                .synchronize_sources()
                .map(|()| engine.capture_export(engine.snapshot.clone()));
            engine.confirm(reply, result);
        }
        Input::HistorianPrefix { ticket, reply } => {
            let result = engine
                .synchronize_sources()
                .and_then(|()| engine.capture_historian_prefix(ticket));
            engine.confirm(reply, result);
        }
        Input::Worker(event) => engine.worker(event),
        Input::Checkpoint { sequence, result } => {
            engine.checkpoint(sequence, result)
        }
        Input::Stop(reply, context) => {
            begin_shutdown(engine, reply, context);
        }
    }
}

/// 处理输入后的持久化、调度与收尾判定；返回 Some 表示应退出。
async fn settle_actor(
    engine: &mut Engine,
    application: &Application,
) -> Option<ActorCompletion> {
    engine.settle_agent_lifecycles().await;
    engine.prepare_worker_authorizations().await;
    engine.persist();
    if engine.commits.is_empty()
        && engine.checkpoints.is_empty()
        && !engine.finalizing
        && !engine.startup_held
    {
        engine.schedule_task_reviews().await;
        engine.schedule();
        engine.persist();
    }
    let ready_to_stop = engine.stopping
        && engine.controls.is_empty()
        && engine.historians.is_empty()
        && engine.commits.is_empty()
        && engine.checkpoints.is_empty()
        && (!application.cancellation().is_cancelled()
            || engine.storage_error.is_some()
            || engine
                .journal
                .as_ref()
                .is_none_or(|journal| journal.is_cleanup()));
    if !ready_to_stop {
        return None;
    }
    if !engine.finalizing && engine.storage_error.is_none() {
        engine.finalizing = true;
        engine.publish(EventKind::Closed);
        engine.persist();
        return None;
    }
    let business = if let Some(error) = &engine.storage_error {
        Err(error.clone())
    } else {
        Ok(())
    };
    let mut cleanup_result = engine.close_agent_compression().await;
    cleanup_result = cleanup_result.and(engine.lua.close().await);
    engine.writer.take();
    if let Some(task) = engine.writer_task.take()
        && let Err(error) = task.await
    {
        cleanup_result = cleanup_result.and(Err(Error::Protocol(format!(
            "Journal写入任务收尾失败：{error}",
        ))));
    }
    Some(ActorCompletion {
        outcome: business.and(cleanup_result.clone()),
        cleanup_result,
    })
}

/// Actor 主循环：等待输入、分派处理并在停止条件满足时退出。
async fn run_host(
    application: Application,
    host: PreparedHost,
    journal: Journal,
) {
    let PreparedHost {
        client: _,
        mut rx,
        ready,
        done,
        completion,
        engine,
    } = host;
    let mut lifetime = ActorLifetime {
        done,
        outcome: None,
    };
    let mut engine = engine;
    let startup =
        start_components(&mut engine, &application, journal, completion).await;
    let _ = ready.send(Some(startup.clone()));
    if let Err(error) = startup {
        engine.storage_error = Some(error.clone());
        engine.stopping = true;
        let mut cleanup_result = engine.close_agent_compression().await;
        cleanup_result = cleanup_result.and(engine.lua.close().await);
        engine.writer.take();
        if let Some(task) = engine.writer_task.take()
            && let Err(error) = task.await
        {
            cleanup_result = cleanup_result.and(Err(Error::Protocol(format!(
                "Journal写入任务收尾失败：{error}",
            ))));
        }
        lifetime.outcome = Some(ActorCompletion {
            outcome: Err(error),
            cleanup_result,
        });
        return;
    }
    let root_cancel = application.cancellation();
    let mut root_seen = false;
    loop {
        match next_input(&mut rx, &root_cancel, &mut root_seen).await {
            NextInput::Input(input) => {
                engine.refresh_mail_trigger().await;
                dispatch_input(&mut engine, &application, input).await;
                if let Err(error) = engine.drain_instruction_releases().await {
                    engine
                        .snapshot
                        .notices
                        .push(format!("指令快照释放失败：{error}"));
                }
            }
            NextInput::Cancelled => {
                engine.cancel_confirmations();
                continue;
            }
            NextInput::Closed => break,
        }
        let Some(result) = settle_actor(&mut engine, &application).await else {
            continue;
        };
        lifetime.outcome = Some(result.clone());
        tracing::info!(
            event = "shutdown_completed",
            success = result.outcome.is_ok(),
            "协调器收尾完成"
        );
        for reply in engine.stop_waiters.drain(..) {
            let _ = reply.send(result.outcome.clone());
        }
        break;
    }
}

/// 业务失败与真实资源收尾分别拥有结果，宿主逆操作只消费后者。
#[derive(Clone)]
pub(crate) struct ActorCompletion {
    pub outcome: Result<()>,
    pub cleanup_result: Result<()>,
}

struct ActorLifetime {
    done: watch::Sender<Option<ActorCompletion>>,
    outcome: Option<ActorCompletion>,
}
impl Drop for ActorLifetime {
    fn drop(&mut self) {
        let result = self.outcome.take().unwrap_or_else(|| {
            let error = Error::Protocol("协调器任务非正常终止".into());
            ActorCompletion {
                outcome: Err(error.clone()),
                cleanup_result: Err(error),
            }
        });
        let _ = self.done.send(Some(result));
    }
}
impl Engine {
    /// 所有模型可见性、实际执行和委派均消费目录的同一展开结果。
    pub(crate) fn role_allows(
        &self,
        role: &Role,
        name: &str,
        permission: &Permission,
    ) -> bool {
        self.capabilities
            .resolve(role)
            .is_ok_and(|selection| role.allows(&selection, name, permission))
    }
    pub(crate) fn task_allows(
        &self,
        task: Id,
        name: &str,
        permission: &Permission,
    ) -> bool {
        self.task_allows_in_directory(
            task,
            name,
            permission,
            &self.capabilities,
        )
    }
    pub(crate) fn task_allows_in_directory(
        &self,
        task: Id,
        name: &str,
        permission: &Permission,
        directory: &crate::capability::Directory,
    ) -> bool {
        let role_allows = |role: &Role| {
            directory.resolve(role).is_ok_and(|selection| {
                role.allows(&selection, name, permission)
            })
        };
        let mut current = Some(task);
        while let Some(id) = current {
            let Some(t) = self.snapshot.execution(id) else {
                return false;
            };
            if t.authority
                .as_ref()
                .is_some_and(|v| !v.iter().any(|n| n == name))
                || t.ceiling.as_ref().is_some_and(|r| !role_allows(r))
                || t.handoff_ceilings.values().any(|role| !role_allows(role))
                || t.handoff_ceilings.keys().any(|run| {
                    self.snapshot
                        .runs
                        .get(run)
                        .and_then(|run| self.snapshot.subject(run.agent))
                        .is_none_or(|subject| {
                            self.snapshot
                                .roles
                                .get(&subject.role)
                                .is_none_or(|role| !role_allows(role))
                        })
                })
            {
                return false;
            }
            if let Some(agent) = t.assigned {
                if !self.created_agent_allows_in_directory(
                    agent, name, permission, directory,
                ) {
                    return false;
                }
                if name == "subagent"
                    && self.snapshot.supervisors.contains(&agent)
                {
                    return false;
                }
                let Some(subject) = self.snapshot.subject(agent) else {
                    return false;
                };
                let Some(role) = self.snapshot.roles.get(&subject.role) else {
                    return false;
                };
                if !role_allows(role) {
                    return false;
                }
            }
            current = self.permission_parent(id);
        }
        true
    }
    pub(crate) fn id(&mut self) -> Id {
        self.snapshot.next_id += 1;
        self.snapshot.next_id
    }
    pub(crate) fn publish(&mut self, kind: EventKind) {
        if matches!(kind, EventKind::Changed)
            && let Some(knowledge) = &self.knowledge
        {
            knowledge.refresh(&self.snapshot);
        }
        self.enqueue_event(kind);
    }

    fn enqueue_event(&mut self, kind: EventKind) {
        self.snapshot.sequence += 1;
        if !matches!(
            kind,
            EventKind::TextDelta { .. } | EventKind::ToolProgress { .. }
        ) {
            self.checkpoints.push(self.snapshot.sequence);
        }
        self.outgoing.push(Event {
            sequence: self.snapshot.sequence,
            kind,
        });
    }

    /// 解析角色定义。
    ///
    /// 角色名来自快照里的 Agent 记录，正常情况下必然已登记。角色缺
    /// 失说明快照与配置不一致，这里显式报错以保持索引可用：单写
    /// 者一旦 panic，整个协调器连同所有在跑的 Agent 都会一起终止。
    pub(crate) fn role_of(&self, name: &str) -> Result<&Role> {
        self.snapshot
            .roles
            .get(name)
            .ok_or_else(|| Error::Unknown(format!("role {name}")))
    }

    /// 解析执行记录；Run 已消失意味着该调用已失效，按取消处理。
    pub(crate) fn run_of(&self, run: Id) -> Result<&Run> {
        self.snapshot.runs.get(&run).ok_or(Error::Cancelled)
    }

    /// 解析 Agent 记录；Agent 已消失同样意味着调用已失效。
    pub(crate) fn agent_of(&self, agent: Id) -> Result<&Agent> {
        self.ensure_agent_available(agent)?;
        self.snapshot.agents.get(&agent).ok_or(Error::Cancelled)
    }

    /// 解析会话记录；会话已消失意味着请求已失效。
    pub(crate) fn session_of(&self, session: Id) -> Result<&Session> {
        self.snapshot.sessions.get(&session).ok_or(Error::Cancelled)
    }

    /// 解析显式任务记录；任务已消失意味着请求已失效。
    pub(crate) fn task_of(&self, task: Id) -> Result<&Task> {
        self.snapshot.tasks.get(&task).ok_or(Error::Cancelled)
    }

    pub(crate) fn check_revision(
        &self,
        id: Id,
        revision: u64,
    ) -> Result<&Task> {
        let task = self
            .snapshot
            .tasks
            .get(&id)
            .ok_or_else(|| Error::Unknown(format!("task {id}")))?;
        if task.revision != revision {
            return Err(Error::Conflict {
                expected: revision,
                actual: task.revision,
            });
        }
        Ok(task)
    }
    pub(crate) fn command_internal(&mut self, command: Command) -> Result<Id> {
        self.command(command)
    }
    pub(crate) fn assign_internal(&mut self, task: Id, agent: Id) {
        self.assign(task, agent);
    }
    pub(crate) fn check_agent(&self, agent: Id, task: Id) -> Result<()> {
        self.ensure_agent_available(agent)?;
        self.ensure_workspace_available(agent)?;
        let a = self
            .snapshot
            .agents
            .get(&agent)
            .ok_or_else(|| Error::Unknown("agent".into()))?;
        let execution =
            self.snapshot.execution(task).ok_or(Error::Cancelled)?;
        let role = self.role_of(&a.role)?;
        if let Some(ceiling) = &execution.ceiling
            && ((role.write && !ceiling.write)
                || (role.execute && !ceiling.execute)
                || (role.manage && !ceiling.manage))
        {
            return Err(Error::PermissionDenied(
                "delegation cannot widen execution permissions".into(),
            ));
        }
        if let Some(authority) = &execution.authority
            && role.tools.iter().any(|t| !authority.contains(t))
        {
            return Err(Error::PermissionDenied(
                "delegation cannot widen tool authority".into(),
            ));
        }
        Ok(())
    }
    pub(crate) fn assign(&mut self, task: Id, agent: Id) {
        let metadata = self.snapshot.task_metadata.entry(task).or_default();
        let stale_review = metadata.review_task.take();
        metadata.started = true;
        metadata.paused = false;
        metadata.stop = None;
        metadata.review_blocked = None;
        metadata.artifact = None;
        if let Some(review) = stale_review
            && let Some(run) = self
                .snapshot
                .tasks
                .get(&review)
                .and_then(|task| task.attempts.last())
            && let Some(control) = self.controls.get_mut(run)
        {
            control.cancel.cancel();
        }
        for a in self.snapshot.agents.values_mut() {
            a.queue.retain(|id| *id != task);
        }
        let t = self.snapshot.tasks.get_mut(&task).unwrap();
        t.completion = None;
        t.assigned = Some(agent);
        t.state = TaskState::Queued;
        t.revision += 1;
        t.lease += 1;
        t.error = None;
        self.snapshot
            .agents
            .get_mut(&agent)
            .unwrap()
            .queue
            .push(task);
    }
    pub(crate) fn cancel(&mut self, id: Id, cascade: bool) -> Result<()> {
        if self
            .snapshot
            .tasks
            .get(&id)
            .is_some_and(|task| task.completion.is_some())
        {
            return Err(Error::TaskCompletionRejected(
                TaskCompletionRejection::AlreadyCompleted,
            ));
        }
        self.cancel_pending_tree(id, cascade)
    }

    /// 撤销尚未完成的任务树，保留已确认完成节点并继续遍历其后代。
    pub(crate) fn cancel_pending_tree(
        &mut self,
        id: Id,
        cascade: bool,
    ) -> Result<()> {
        if cascade {
            let children = self
                .snapshot
                .tasks
                .values()
                .filter(|t| t.parent == Some(id))
                .map(|t| t.id)
                .collect::<Vec<_>>();
            for child in children {
                self.cancel_pending_tree(child, true)?;
            }
        }
        if self
            .snapshot
            .tasks
            .get(&id)
            .is_some_and(|task| task.completion.is_some())
        {
            return Ok(());
        }
        let t = self
            .snapshot
            .execution_mut(id)
            .ok_or_else(|| Error::Unknown("task".into()))?;
        if t.state.terminal() {
            return Ok(());
        }
        let run = t
            .attempts
            .last()
            .copied()
            .filter(|r| self.controls.contains_key(r));
        if let Some(run) = run {
            let control = self.controls.get_mut(&run).unwrap();
            control.pause = false;
            control.handoff = None;
            control.cancel.cancel();
            t.state = TaskState::Cancelling;
        } else {
            t.state = TaskState::Cancelled;
        }
        t.revision += 1;
        // 显式取消撤销暂停门控，终态仍保留拆分及停止证据。
        if let Some(metadata) = self.snapshot.task_metadata.get_mut(&id) {
            metadata.paused = false;
        }
        for agent in self.snapshot.agents.values_mut() {
            agent.queue.retain(|queued| *queued != id);
        }
        Ok(())
    }
    pub(crate) fn builder(&self, model: &str) -> ContextBuilder {
        let definition = self.config.providers.iter().find_map(|provider| {
            provider
                .models
                .iter()
                .find(|definition| provider.model_id(definition) == model)
        });
        ContextBuilder {
            limit: definition.map_or(self.config.context_limit, |model| {
                model.context_length
            }),
            output_reserve: definition
                .map_or(self.config.output_reserve, |model| {
                    model.output_reserve()
                }),
            margin: 512,
        }
    }
}
