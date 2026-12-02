//! agent业务状态的唯一写者，接收用户命令、Worker事实与Journal提交确认
//!
//! Worker在Actor之外等待模型和工具，不能让本循环等待会反向请求授权的服务。
//! 快照表示当前内存事实；命令/批准的成功确认仍须经过有序检查点落盘
use crate::components::coordinator::SnapshotReader;
use crate::declarations::AgentSettings;
use crate::*;
use std::collections::BTreeMap;
use tokio::sync::{broadcast, mpsc, oneshot, watch};
use tokio_util::sync::CancellationToken;

pub(crate) enum Input {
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
    /// core 目录已完成准备后的当前发布顺序；不改变在途 Run。
    ModelAvailability(Vec<String>),
    /// 仅冻结读输入；投影在Actor外等待，不经过命令确认/检查点写入。
    Inspect {
        agent: Id,
        catalog: Vec<ToolSpec>,
        reply: oneshot::Sender<Result<crate::runner::InspectionSeed>>,
    },
    /// 可信用户ctx边缘；不把此通道或principal暴露给模型/普通扩展。
    ContextTool {
        agent: Id,
        tool: ContextTool,
        arguments: serde_json::Value,
        reply: oneshot::Sender<Result<crate::runner::Authorization>>,
    },
    DurableSnapshot(oneshot::Sender<Result<Snapshot>>),
    Worker(crate::runner::WorkerEvent),
    Stop(
        oneshot::Sender<Result<()>>,
        Option<composition_compat::GuestContext>,
    ),
}
pub(crate) struct PreparedLua {
    pub definition: LuaToolDefinition,
    pub compiled: composition_host::language::Compiled,
    pub reply: oneshot::Sender<Result<Id>>,
    pub origin: Option<(Id, ToolSpec, ToolCall)>,
}
/// 可信用户的有界命令客户端；模型不得任意生成此管理 API 的命令
#[derive(Clone)]
pub struct Client {
    pub(crate) snapshot_reader: std::rc::Rc<SnapshotReader>,
    capabilities: crate::capability::Directory,
    owns_host: bool,
    ready: watch::Receiver<Option<Result<()>>>,
    completion: watch::Receiver<Option<Result<()>>>,
    application: Application,
    pub(crate) tx: mpsc::Sender<Input>,
    events: broadcast::Sender<Event>,
}
impl Client {
    /// 原 Actor 的最终排空回执；None 表示尚未完成，失败保留原错误。
    /// 只观察真实 Run、Journal writer 与语言资源收尾，不提交关闭请求。
    pub fn shutdown_result(&self) -> Option<Result<()>> {
        self.completion.borrow().clone()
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
                &definition.name,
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
    /// 只读检视下一次统一上下文候选，不创建Run或执行摘要；未来ID明确未知。
    /// 临时正文最多2MiB，投影失败记录在report.problem而非退回旧请求。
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
    pub(crate) async fn raw_snapshot(&self) -> Result<Snapshot> {
        crate::capability::service::snapshot(&self.application).await?;
        let (tx, rx) = oneshot::channel();
        self.tx
            .send(Input::Snapshot(tx))
            .await
            .map_err(|_| Error::Interrupted)?;
        rx.await.map_err(|_| Error::Interrupted)
    }
    /// 维护与索引只摄取已落盘的不可变消息；不改变普通UI快照的低延迟合同。
    pub async fn durable_snapshot(&self) -> Result<Snapshot> {
        self.wait_ready().await?;
        crate::capability::service::snapshot(&self.application).await?;
        let (tx, rx) = oneshot::channel();
        self.tx
            .send(Input::DurableSnapshot(tx))
            .await
            .map_err(|_| Error::Interrupted)?;
        rx.await.map_err(|_| Error::Interrupted)?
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
pub(crate) struct Control {
    pub completion: Option<Result<()>>,
    /// Run已见工具身份，只允许同一generation继续出现，首次出现的新工具另行冻结。
    pub generations: BTreeMap<String, u64>,
    pub selection: crate::capability::Selection,
    pub cancel: CancellationToken,
    /// 温和停止只阻止下一请求，保留已接受工具的取消域。
    pub stop: CancellationToken,
    pub pause: bool,
    pub handoff: Option<Id>,
    /// 当前请求实际投影中的知识版本；随Run释放，不写入业务Snapshot。
    pub knowledge_visible: Vec<magumu_knowledge::Entry>,
}
pub(crate) struct Engine {
    pub runtime_prompt: crate::runtime_prompt::RuntimePrompt,
    pub role_prompts: BTreeMap<String, PromptInstructions>,
    pub model_prompts: BTreeMap<String, Vec<InstructionSection>>,
    pub child_answers: BTreeMap<
        Id,
        oneshot::Sender<Result<crate::components::policy::Answer>>,
    >,
    pub capabilities: crate::capability::Directory,
    pub knowledge: Option<crate::knowledge::KnowledgeRuntime>,
    /// 显式Historian归Coordinator所有；关闭等待取消和作用域回收完成。
    pub historians: BTreeMap<Id, HistorianJob>,
    pub approval_matcher: crate::approval::ApprovalMatcher,
    pub permission_matcher: crate::permission::PolicyMatcher,
    pub auto_grants: BTreeMap<(Id, String), ApprovalSource>,
    pub waiting_approvals: BTreeMap<Id, (ToolSpec, ToolCall)>,
    pub writer: Option<mpsc::UnboundedSender<crate::checkpoint::Write>>,
    pub writer_task: Option<tokio::task::JoinHandle<()>>,
    pub commits: BTreeMap<u64, crate::checkpoint::Batch>,
    pub deferred_workers: Vec<crate::runner::WorkerEvent>,
    pub finalizing: bool,
    pub snapshot: Snapshot,
    pub config: AgentSettings,
    pub models: Models,
    pub available_models: Vec<String>,
    pub tools: Tools,
    pub journal: Option<crate::components::journal::JournalClient>,
    pub checkpoints: Vec<Snapshot>,
    pub outgoing: Vec<Event>,
    pub confirmations: Vec<Box<dyn FnOnce(Option<Error>)>>,
    pub client: Client,
    pub events: broadcast::Sender<Event>,
    pub controls: BTreeMap<Id, Control>,
    pub answers: BTreeMap<
        Id,
        oneshot::Sender<Result<crate::components::policy::Answer>>,
    >,
    pub stopping: bool,
    pub stop_waiters: Vec<oneshot::Sender<Result<()>>>,
    pub lua: LuaTools,
    pub registrations: BTreeMap<String, Registration>,
    pub _resource_registrations: Vec<Registration>,
    pub storage_error: Option<Error>,
}
pub(crate) struct HistorianJob {
    pub cancel: CancellationToken,
}
impl Drop for HistorianJob {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}
/// Start within LocalSet. The coordinator owns state; model/tool futures are
/// separate cooperative tasks and report facts back over a bounded channel.
pub fn start(
    config: Config,
    models: Models,
    tools: Tools,
    journal: Journal,
    snapshot: Snapshot,
) -> Result<Client> {
    config.validate()?;
    start_host(
        Application::new(),
        true,
        config.agent,
        models,
        tools,
        journal,
        snapshot,
    )
}
/// 在已有 application 内启动单写者，复用模型/工具/Journal 和恢复快照
///
/// 必须在 LocalSet 内调用；配置/恢复校验失败同步返回错误，装配失败经 ready 传播
/// 返回 Client 不拥有外部宿主，关闭仅收尾自身服务，不关闭无关组件
pub fn start_in_application(
    application: Application,
    config: Config,
    models: Models,
    tools: Tools,
    journal: Journal,
    snapshot: Snapshot,
) -> Result<Client> {
    config.validate()?;
    start_host(
        application,
        false,
        config.agent,
        models,
        tools,
        journal,
        snapshot,
    )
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
) -> Result<Client> {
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
}
fn start_host(
    application: Application,
    owns_host: bool,
    config: AgentSettings,
    models: Models,
    tools: Tools,
    journal: Journal,
    snapshot: Snapshot,
) -> Result<Client> {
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
    mut snapshot: Snapshot,
    knowledge: Option<crate::knowledge::KnowledgeRuntime>,
) -> Result<Client> {
    config.validate()?;
    snapshot.validate_domains()?;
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
    if let Some(knowledge) = &knowledge {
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
    for agent in snapshot.agents.values() {
        if !snapshot.roles.contains_key(&agent.role)
            || !snapshot.sessions.contains_key(&agent.session)
        {
            return Err(Error::Configuration(
                "recovered agent references missing role/session".into(),
            ));
        }
    }
    for task in snapshot.tasks.values() {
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
    let (tx, mut rx) = mpsc::channel(128);
    let (events, _) = broadcast::channel(256);
    let (ready, readiness) = watch::channel(None);
    let (done, completion) = watch::channel(None);
    let client = Client {
        snapshot_reader: Default::default(),
        capabilities: capabilities.clone(),
        owns_host,
        ready: readiness,
        completion: completion.clone(),
        application: application.clone(),
        tx,
        events: events.clone(),
    };
    let lua = LuaTools::in_application(application.clone())?;
    let registrations = BTreeMap::new();
    let resource_registrations = crate::resources::register(&tools, &client)?;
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
    let engine = Engine {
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
        client: client.clone(),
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
    tokio::task::spawn_local(async move {
        let mut lifetime = ActorLifetime {
            done,
            outcome: None,
        };
        let mut engine = engine;
        if let Err(error) = application.start().await {
            engine.storage_error = Some(Error::Protocol(error.to_string()));
            engine.stopping = true;
        }
        if !engine.stopping
            && let Err(error) = crate::capability::service::install(
                &application,
                engine.capabilities.clone(),
            )
            .await
        {
            engine.storage_error = Some(error);
            engine.stopping = true;
        }
        if !engine.stopping {
            match crate::components::journal::install(&application, journal)
                .await
            {
                Ok(journal) => engine.journal = Some(journal),
                Err(error) => {
                    engine.storage_error = Some(error);
                    engine.stopping = true;
                }
            }
        }
        if !engine.stopping
            && let Err(error) = crate::components::model_budget::install(
                &application,
                engine.config.max_per_model,
            )
            .await
        {
            engine.storage_error = Some(error);
            engine.stopping = true;
        }
        if !engine.stopping {
            match crate::components::model::install(
                &application,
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
                crate::components::context::install(&application).await
        {
            engine.storage_error = Some(error);
            engine.stopping = true;
        }
        if !engine.stopping {
            match crate::components::model_directory::snapshot(&application)
                .await
            {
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
                    .register(
                        &engine.tools,
                        definition.spec(),
                        definition.source,
                    )
                    .await
                {
                    Ok(registration) => {
                        engine
                            .registrations
                            .insert(definition.name, registration);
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
                crate::components::workspace::install(&application).await
        {
            engine.storage_error = Some(error);
            engine.stopping = true;
        }
        if !engine.stopping
            && let Err(error) = crate::resources::install(
                &application,
                engine.config.resources.clone(),
            )
            .await
        {
            engine.storage_error = Some(error);
            engine.stopping = true;
        }
        if !engine.stopping
            && let Err(error) =
                crate::components::catalog::install(&application).await
        {
            engine.storage_error = Some(error);
            engine.stopping = true;
        }
        if !engine.stopping {
            match crate::components::catalog::snapshot(&application).await {
                Ok(catalog) => engine.snapshot.catalog = catalog,
                Err(error) => {
                    engine.storage_error = Some(error);
                    engine.stopping = true;
                }
            }
        }
        if !engine.stopping {
            match crate::components::coordinator::install(
                &application,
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
                &application,
                engine.client.clone(),
            )
            .await
        {
            engine.storage_error = Some(error);
            engine.stopping = true;
        }
        if let Some(error) = engine.storage_error.clone() {
            let _ = ready.send(Some(Err(error)));
            lifetime.outcome = Some(Ok(()));
            return;
        }
        if let Err(error) = crate::components::inspection::install(
            &application,
            engine.client.clone(),
        )
        .await
        {
            let _ = ready.send(Some(Err(error)));
            lifetime.outcome = Some(Ok(()));
            return;
        }
        if let Err(error) = crate::components::context_tools::install(
            &application,
            engine.client.clone(),
        )
        .await
        {
            let _ = ready.send(Some(Err(error)));
            lifetime.outcome = Some(Ok(()));
            return;
        }
        if let Some(journal) = &engine.journal {
            let (writer, task) = crate::checkpoint::start(
                journal.clone(),
                engine.client.tx.clone(),
            );
            engine.writer = Some(writer);
            engine.writer_task = Some(task);
        }
        engine.publish(EventKind::Changed);
        engine.persist();
        let _ =
            ready.send(Some(engine.storage_error.clone().map_or(Ok(()), Err)));
        let root_cancel = application.cancellation();
        let mut root_seen = false;
        loop {
            let input = tokio::select! {
                input = rx.recv() => match input {
                    Some(input) => input,
                    None => break,
                },
                _ = root_cancel.cancelled(), if !root_seen => {
                    root_seen = true;
                    engine.cancel_confirmations();
                    continue;
                }
            };
            match input {
                Input::CompleteTask {
                    agent,
                    task,
                    run,
                    lease,
                    summary,
                    reply,
                } => {
                    let result =
                        engine.complete_task(agent, task, run, lease, summary);
                    engine.confirm(reply, result);
                }
                Input::AdmitTaskModel {
                    run,
                    input,
                    output,
                    retry,
                    reply,
                } => {
                    let result =
                        engine.admit_task_model(run, input, output, retry);
                    engine.confirm(reply, result);
                }
                Input::PreparedLua(prepared) => {
                    let PreparedLua {
                        definition,
                        compiled,
                        reply,
                        origin,
                    } = *prepared;
                    let refreshed =
                        crate::capability::service::snapshot(&application)
                            .await;
                    let authority = refreshed.and_then(|_| {
                        origin.map_or(Ok(()), |(run, spec, call)| {
                            engine.recheck_permission(run, &spec, &call)
                        })
                    });
                    let result = if engine.stopping {
                        Err(Error::Interrupted)
                    } else if let Err(error) = authority {
                        Err(error)
                    } else if !engine
                        .admits(&Command::LoadLua(definition.clone()))
                    {
                        Err(Error::Protocol(
                            "Journal提交积压，暂不接受新增工作".into(),
                        ))
                    } else {
                        engine
                            .lua
                            .register_prepared(
                                &engine.tools,
                                definition.spec(),
                                compiled,
                            )
                            .map(|registration| {
                                engine.registrations.insert(
                                    definition.name.clone(),
                                    registration,
                                );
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
                Input::Command(command, reply) => {
                    let kind = command.kind();
                    let result = if engine.stopping {
                        Err(Error::Interrupted)
                    } else if !engine.admits(&command) {
                        Err(Error::Protocol(
                            "Journal提交积压，暂不接受新增工作".into(),
                        ))
                    } else {
                        engine.command(command)
                    };
                    let result =
                        engine.storage_error.clone().map_or(result, Err);
                    engine.confirm_command(kind, reply, result);
                }
                Input::ModelAvailability(available) => {
                    engine.update_model_availability(available);
                }
                Input::Snapshot(reply) => {
                    engine.snapshot.tool_selections = engine
                        .snapshot
                        .roles
                        .iter()
                        .map(|(name, role)| {
                            (
                                name.clone(),
                                engine
                                    .capabilities
                                    .resolve(role)
                                    .unwrap_or_default(),
                            )
                        })
                        .collect();
                    if let Ok(components) = engine.lua.status().await {
                        engine.snapshot.components = components;
                    }
                    let _ = reply.send(engine.snapshot.clone());
                }
                Input::Inspect {
                    agent,
                    catalog,
                    reply,
                } => {
                    let _ = reply.send(engine.inspection_seed(agent, catalog));
                }
                Input::ContextTool {
                    agent,
                    tool,
                    arguments,
                    reply,
                } => {
                    let result =
                        engine.user_context_tool(agent, tool, arguments);
                    engine.confirm(reply, result);
                }
                Input::DurableSnapshot(reply) => {
                    let result = engine.synchronize_sources();
                    let result = result.map(|()| engine.snapshot.clone());
                    engine.confirm(reply, result);
                }
                Input::Worker(event) => engine.worker(event),
                Input::Checkpoint { sequence, result } => {
                    engine.checkpoint(sequence, result)
                }
                Input::Stop(reply, context) => {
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
            }
            engine.persist();
            if engine.commits.is_empty()
                && engine.checkpoints.is_empty()
                && !engine.finalizing
            {
                engine.schedule();
                engine.persist();
            }
            if engine.stopping
                && engine.controls.is_empty()
                && engine.historians.is_empty()
                && engine.commits.is_empty()
                && engine.checkpoints.is_empty()
                && (!application.cancellation().is_cancelled()
                    || engine.storage_error.is_some()
                    || engine
                        .journal
                        .as_ref()
                        .is_none_or(|journal| journal.is_cleanup()))
            {
                if !engine.finalizing && engine.storage_error.is_none() {
                    engine.finalizing = true;
                    engine.publish(EventKind::Closed);
                    engine.persist();
                    continue;
                }
                let result = if let Some(error) = &engine.storage_error {
                    Err(error.clone())
                } else {
                    Ok(())
                }
                .and(engine.lua.close().await);
                engine.writer.take();
                if let Some(task) = engine.writer_task.take() {
                    let _ = task.await;
                }
                lifetime.outcome = Some(result.clone());
                tracing::info!(
                    event = "shutdown_completed",
                    success = result.is_ok(),
                    "协调器收尾完成"
                );
                for reply in engine.stop_waiters.drain(..) {
                    let _ = reply.send(result.clone());
                }
                break;
            }
        }
    });
    Ok(client)
}
struct ActorLifetime {
    done: watch::Sender<Option<Result<()>>>,
    outcome: Option<Result<()>>,
}
impl Drop for ActorLifetime {
    fn drop(&mut self) {
        let result = self.outcome.take().unwrap_or_else(|| {
            Err(Error::Protocol("协调器任务非正常终止".into()))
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
        let mut current = Some(task);
        while let Some(id) = current {
            let Some(t) = self.snapshot.execution(id) else {
                return false;
            };
            if t.authority
                .as_ref()
                .is_some_and(|v| !v.iter().any(|n| n == name))
                || t.ceiling
                    .as_ref()
                    .is_some_and(|r| !self.role_allows(r, name, permission))
                || t.handoff_ceilings
                    .values()
                    .any(|role| !self.role_allows(role, name, permission))
                || t.handoff_ceilings.keys().any(|run| {
                    self.snapshot
                        .runs
                        .get(run)
                        .and_then(|run| self.snapshot.subject(run.agent))
                        .is_none_or(|subject| {
                            self.snapshot.roles.get(&subject.role).is_none_or(
                                |role| {
                                    !self.role_allows(role, name, permission)
                                },
                            )
                        })
                })
            {
                return false;
            }
            if let Some(agent) = t.assigned {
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
                if !self.role_allows(role, name, permission) {
                    return false;
                }
            }
            current = self
                .snapshot
                .tasks
                .get(&id)
                .and_then(|task| task.parent)
                .or_else(|| {
                    self.snapshot
                        .subagents
                        .values()
                        .find(|domain| domain.task == id)
                        .and_then(|domain| {
                            self.snapshot.runs.get(&domain.parent_run)
                        })
                        .map(|run| run.task)
                });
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
        self.snapshot.sequence += 1;
        if !matches!(
            kind,
            EventKind::TextDelta { .. } | EventKind::ToolProgress { .. }
        ) {
            self.checkpoints.push(self.snapshot.clone());
        }
        self.outgoing.push(Event {
            sequence: self.snapshot.sequence,
            kind,
        });
    }

    /// 解析角色定义。
    ///
    /// 角色名来自快照里的 Agent 记录，正常情况下必然已登记。角色缺
    /// 失说明快照与配置不一致，这里显式报错而不是让索引崩溃：单写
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
        if cascade {
            let children = self
                .snapshot
                .tasks
                .values()
                .filter(|t| t.parent == Some(id))
                .map(|t| t.id)
                .collect::<Vec<_>>();
            for child in children {
                self.cancel(child, true)?;
            }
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
