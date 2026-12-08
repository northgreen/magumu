//! 默认关闭的宿主维护生命周期；关闭先撤权、取消并等待模型作用域回收。
use super::*;
use crate::coordinator::ActorClient as Client;
use magumu_knowledge::{
    ClosedPrefix, JobKind, MaintenanceAction, MaintenanceRunner, Publication,
    SystemClock,
};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

/// 宿主显式启动的维护所有权句柄；drop 只请求取消，shutdown 等待实际收尾
pub struct KnowledgeBackground {
    cancel: CancellationToken,
    runner: Rc<MaintenanceRunner>,
    task: Option<tokio::task::JoinHandle<()>>,
    runtime: KnowledgeRuntime,
}
impl KnowledgeBackground {
    /// 等待 client 就绪后装配显式检索能力，并按 config 启动维护
    ///
    /// runtime 与 workspace 来自可信宿主；停用维护不启动付费/checker 循环
    /// 来源只取 durable_snapshot；配置/权限/装配失败保留明确错误
    pub async fn start(
        runtime: KnowledgeRuntime,
        client: Client,
        config: KnowledgeSettings,
        workspace: std::path::PathBuf,
    ) -> Result<Self> {
        config.validate()?;
        // 等待Coordinator发布所有模型和唯一共享预算，再允许第一项后台请求。
        client.wait_ready().await?;
        if config.retrieval.embedding.is_some()
            || config.retrieval.rerank.is_some()
        {
            let application = client.application();
            if [&config.retrieval.embedding, &config.retrieval.rerank]
                .into_iter()
                .flatten()
                .any(|model| model.interface == "knowledge.semantic/v1")
                && application
                    .provider("knowledge.semantic/v1")
                    .await
                    .map_err(|e| Error::Protocol(e.to_string()))?
                    .is_none()
            {
                crate::network_audit::ensure(&application).await?;
                application
                    .install::<super::semantic::SemanticProvider>(
                        super::semantic::SemanticProviderInputs {
                            application: application.clone(),
                            providers: config.providers.clone(),
                        },
                    )
                    .await
                    .map_err(|e| Error::Protocol(e.to_string()))?;
            }
            *runtime.semantic.borrow_mut() =
                Some(super::semantic::SemanticRuntime {
                    application,
                    config: config.retrieval.clone(),
                });
        }
        if let Some(git) = &config.retrieval.git
            && let Err(error) = runtime
                .index_git(&workspace, git, client.application().cancellation())
                .await
        {
            *runtime.maintenance_error.borrow_mut() = Some(error);
        }
        let enabled = config.maintenance.enabled;
        if enabled {
            for kind in [
                JobKind::Verify,
                JobKind::Deduplicate,
                JobKind::ExtractPrimer,
                JobKind::Historian,
            ] {
                if !config.maintenance.jobs.enabled(&kind) {
                    continue;
                }
                let route = config.maintenance.task_models.route(&kind);
                for model in route
                    .candidates(&config.maintenance.model)
                    .map_err(bridge)?
                {
                    client
                        .application()
                        .interfaces()
                        .describe(&crate::components::model::interface(&model))
                        .map_err(|_| {
                            Error::Configuration(
                                "knowledge任务未引用已装配模型".into(),
                            )
                        })?;
                }
            }
        }
        *runtime.maintenance_config.borrow_mut() = config.maintenance.clone();
        let runner = Rc::new(
            MaintenanceRunner::new(
                runtime.store.clone(),
                "maintenance".into(),
                format!("host:{}:{}", std::process::id(), crate::now_ms()),
                Rc::new(super::model::HostModel {
                    retry_reservations: Default::default(),
                    store: runtime.store.clone(),
                    maintenance: config.maintenance.clone(),
                    application: client.application(),
                    budget: config.model_budget,
                    budgets: config.model_budgets.clone(),
                }),
                Some(Rc::new(super::conditions::Conditions {
                    application: client.application(),
                    root: workspace,
                    bindings: config.retrieval.conditions.clone(),
                })),
                Rc::new(SystemClock),
                config.maintenance.clone(),
            )
            .map_err(bridge)?,
        );
        // 独立checker启动前冻结已确认来源，授权不依赖付费周期先被poll。
        if enabled {
            runtime.ingest(&client.durable_snapshot().await?)?;
        }
        runtime.maintenance_authority(enabled);
        *runtime.maintenance_jobs.borrow_mut() = runner.job_statuses();
        let cancel = CancellationToken::new();
        let task = if enabled {
            Some(tokio::task::spawn_local(serve(
                runtime.clone(),
                client,
                runner.clone(),
                cancel.clone(),
                config.maintenance.schedule_ms,
            )))
        } else {
            None
        };
        Ok(Self {
            cancel,
            runner,
            task,
            runtime,
        })
    }
    /// 先撤维护授权和停用 Runner，再取消并等待两条通道及模型作用域退出
    ///
    /// 不关闭前台 Client，后台任务异常终止为 Protocol
    pub async fn shutdown(mut self) -> Result<()> {
        self.runtime.maintenance_authority(false);
        self.runner.set_enabled(false);
        *self.runtime.maintenance_jobs.borrow_mut() =
            self.runner.job_statuses();
        self.cancel.cancel();
        if let Some(task) = self.task.take() {
            task.await
                .map_err(|error| Error::Protocol(error.to_string()))?;
        }
        Ok(())
    }
}
impl Drop for KnowledgeBackground {
    fn drop(&mut self) {
        self.runtime.maintenance_authority(false);
        self.runner.set_enabled(false);
        *self.runtime.maintenance_jobs.borrow_mut() =
            self.runner.job_statuses();
        self.cancel.cancel();
    }
}
async fn serve(
    runtime: KnowledgeRuntime,
    client: Client,
    runner: Rc<MaintenanceRunner>,
    cancel: CancellationToken,
    schedule_ms: u64,
) {
    // 固定两条串行通道，共享取消与状态；checker不等待快照或付费模型。
    tokio::select! {
        biased;
        _ = cancel.cancelled() => {},
        _ = serve_paid(&runtime, &client, &runner, schedule_ms) => {},
        _ = serve_notes(&runtime, &runner, schedule_ms) => {},
    }
}

async fn serve_notes(
    runtime: &KnowledgeRuntime,
    runner: &MaintenanceRunner,
    schedule_ms: u64,
) {
    let mut timer =
        tokio::time::interval(std::time::Duration::from_millis(schedule_ms));
    timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        timer.tick().await;
        let result = runner.run_notes_due().await.map(|_| ()).map_err(bridge);
        record_cycle(runtime, runner, result);
    }
}

async fn serve_paid(
    runtime: &KnowledgeRuntime,
    client: &Client,
    runner: &MaintenanceRunner,
    schedule_ms: u64,
) {
    let mut timer =
        tokio::time::interval(std::time::Duration::from_millis(schedule_ms));
    timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        timer.tick().await;
        let result = cycle(runtime, client, runner).await;
        record_cycle(runtime, runner, result);
    }
}

fn record_cycle(
    runtime: &KnowledgeRuntime,
    runner: &MaintenanceRunner,
    result: Result<()>,
) {
    *runtime.maintenance_jobs.borrow_mut() = runner.job_statuses();
    if let Err(error) = result {
        *runtime.maintenance_error.borrow_mut() = Some(error.clone());
        tracing::warn!(
            event = "knowledge_maintenance_failed",
            error_kind = error.kind(),
            "知识维护未发布，保留原文"
        );
    }
}
async fn cycle(
    runtime: &KnowledgeRuntime,
    client: &Client,
    runner: &MaintenanceRunner,
) -> Result<()> {
    let mut snapshot = client.durable_snapshot().await?;
    runtime.ingest(&snapshot)?;
    for publication in
        runtime.store.publications("maintenance").map_err(bridge)?
    {
        if runner.job_enabled(&JobKind::Historian)
            && publication.lease.job == "historian"
        {
            let _ = deliver(client, publication).await;
        }
    }
    // receipt重放会提交Journal；计划必须来自重放后的持久快照。
    snapshot = client.durable_snapshot().await?;
    runtime.ingest(&snapshot)?;
    // 每job发布独立事务；一个失败不跳过其他job，也不重放失败写入。
    let mut first_error = runner.run_paid_due().await.err().map(bridge);
    if !runner.job_enabled(&JobKind::Historian) {
        return first_error.map_or(Ok(()), Err);
    }
    for session in snapshot.sessions.values() {
        if session.recovery.sources.is_empty() {
            continue;
        }
        let mut frozen = session.clone();
        // sources只在已确认Journal边界登记；不把未登记的尾部当持久前缀。
        frozen.messages.truncate(frozen.recovery.sources.len());
        let plan = HistorianPlan::closed(frozen.clone(), vec![2048, 1024]);
        if plan.validate().is_err() {
            continue;
        }
        let sources = frozen.recovery.sources[..plan.end]
            .iter()
            .map(|entry| entry.reference.clone())
            .collect::<Vec<_>>();
        if frozen
            .recovery
            .compartments
            .last()
            .is_some_and(|layer| layer.sources == sources)
        {
            continue;
        }
        let prefix = ClosedPrefix {
            session: session.id.to_string(),
            revision: session.context_revision,
            sources: frozen.recovery.sources[..plan.end]
                .iter()
                .map(|entry| runtime.source(&entry.reference))
                .collect::<Result<_>>()?,
            text: serde_json::to_string(&frozen.messages[..plan.end])?,
            projection_operations: vec![
                frozen.recovery.historian_generation.to_string(),
            ],
        };
        let result = async {
            let publication = runner
                .run(JobKind::Historian, Some(prefix))
                .await
                .map_err(bridge)?;
            deliver(client, publication).await
        }
        .await;
        if let Err(error) = result {
            first_error.get_or_insert(error);
        }
    }
    first_error.map_or(Ok(()), Err)
}
async fn deliver(client: &Client, publication: Publication) -> Result<()> {
    let (reply, response) = oneshot::channel();
    client
        .tx
        .send(crate::coordinator::Input::Worker(
            crate::runner::WorkerEvent::Knowledge { publication, reply },
        ))
        .await
        .map_err(|_| Error::Interrupted)?;
    response.await.map_err(|_| Error::Interrupted)?
}
impl crate::coordinator::Engine {
    pub(crate) fn consume_knowledge(
        &mut self,
        publication: Publication,
    ) -> Result<()> {
        let runtime = self
            .knowledge
            .as_ref()
            .ok_or_else(|| Error::Configuration("未装配知识库".into()))?;
        let receipt = format!(
            "{}:{}:{}",
            publication.lease.job,
            publication.lease.holder,
            publication.lease.generation
        );
        let recorded =
            runtime.store.publications("maintenance").map_err(bridge)?;
        if !recorded.iter().any(|record| {
            record.lease == publication.lease
                && record.actions == publication.actions
        }) {
            return Err(Error::PermissionDenied("非持久化publication".into()));
        }
        let [
            MaintenanceAction::History {
                prefix,
                compartments,
            },
        ] = publication.actions.as_slice()
        else {
            return Err(Error::InvalidArguments("非Historian发布".into()));
        };
        let id: Id = prefix
            .session
            .parse()
            .map_err(|_| Error::InvalidArguments("session".into()))?;
        let session =
            self.snapshot.sessions.get(&id).ok_or(Error::Cancelled)?;
        if session.recovery.knowledge_publications.contains(&receipt) {
            return Ok(());
        }
        runtime.ingest(&self.snapshot)?;
        for source in &prefix.sources {
            runtime
                .store
                .original("maintenance", source)
                .map_err(bridge)?;
        }
        let generation = prefix
            .projection_operations
            .first()
            .and_then(|value| value.parse().ok())
            .ok_or_else(|| Error::InvalidArguments("投影代次".into()))?;
        let sources = prefix
            .sources
            .iter()
            .map(|source| runtime.agent_source(source))
            .collect::<Result<Vec<_>>>()?;
        let end = sources.len();
        if end > session.messages.len()
            || prefix.text != serde_json::to_string(&session.messages[..end])?
        {
            return Err(Error::Protocol("闭合前缀已变化".into()));
        }
        let digest = crate::context::digest(&session.messages[..end]);
        let layers = compartments
            .iter()
            .map(|layer| Compartment {
                level: layer.level as u8,
                sources: sources.clone(),
                source_revision: prefix.revision,
                digest,
                text: layer.summary.clone(),
                generator: "knowledge.historian/v1".into(),
                budget: 65536,
                generation,
            })
            .collect();
        self.publish_compartments(id, prefix.revision, generation, layers)?;
        self.snapshot
            .sessions
            .get_mut(&id)
            .unwrap()
            .recovery
            .knowledge_publications
            .push(receipt);
        self.publish(EventKind::Changed);
        Ok(())
    }
}
