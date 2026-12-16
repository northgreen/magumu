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
    /// 来源只取已确认的 Actor 状态；配置、权限及装配失败保留明确错误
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
            runtime.ingest(&client.durable_actor_snapshot().await?)?;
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
    let initial = client.durable_actor_snapshot().await?;
    runtime.ingest(&initial)?;
    let historian = runner.job_enabled(&JobKind::Historian);
    let mut receipts = runtime
        .store
        .publications("maintenance")
        .map_err(bridge)?
        .into_iter()
        .filter(|publication| historian && publication.lease.job == "historian")
        .peekable();
    let snapshot = if receipts.peek().is_some() {
        drop(initial);
        for publication in receipts {
            let _ = deliver(client, publication).await;
        }
        // Receipt replay can advance the confirmed recovery state.
        let snapshot = client.durable_actor_snapshot().await?;
        runtime.ingest(&snapshot)?;
        snapshot
    } else {
        initial
    };
    let tickets = historian_tickets(snapshot, historian)?;
    // 每job发布独立事务；一个失败不跳过其他job，也不重放失败写入。
    let mut first_error = runner.run_paid_due().await.err().map(bridge);
    for ticket in tickets {
        let result = async {
            let prefix =
                capture_historian_prefix(client, runtime, ticket).await?;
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
fn live_sessions(snapshot: &Snapshot) -> impl Iterator<Item = Id> + '_ {
    snapshot
        .agents
        .values()
        .chain(snapshot.subagents.values().map(|domain| &domain.agent))
        .map(|agent| agent.session)
}

fn historian_tickets(
    snapshot: Snapshot,
    enabled: bool,
) -> Result<Vec<HistorianTicket>> {
    if !enabled {
        return Ok(Vec::new());
    }
    let owners = live_sessions(&snapshot).collect::<BTreeSet<_>>();
    snapshot
        .sessions
        .into_iter()
        .filter(|(id, _)| owners.contains(id))
        .filter_map(|(_, session)| ready_historian_plan(session))
        .map(|plan| HistorianTicket::from_plan(&plan))
        .collect()
}

fn ready_historian_plan(mut session: Session) -> Option<HistorianPlan> {
    // sources只在已确认Journal边界登记；不把未登记的尾部当持久前缀。
    session.messages.truncate(session.recovery.sources.len());
    let plan = HistorianPlan::closed(session, vec![2048, 1024]);
    plan.validate().ok()?;
    let sources = &plan.session.recovery.sources[..plan.end];
    if already_compartmentalized(&plan.session, sources) {
        return None;
    }
    Some(plan)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct HistorianTicket {
    session: Id,
    revision: u64,
    generation: u64,
    confirmed_len: usize,
    end: usize,
    fingerprint: u64,
    tombstones: u64,
}

pub(crate) struct HistorianPrefix {
    sources: Vec<SourceEntry>,
    messages: Vec<Message>,
}

impl HistorianTicket {
    fn from_plan(plan: &HistorianPlan) -> Result<Self> {
        let session = &plan.session;
        Ok(Self {
            session: session.id,
            revision: session.context_revision,
            generation: plan.generation,
            confirmed_len: session.messages.len(),
            end: plan.end,
            fingerprint: prefix_fingerprint(
                &session.recovery.sources[..plan.end],
                &session.messages[..plan.end],
            )?,
            tombstones: magumu_context::json_fingerprint(
                &session.recovery.deleted_sources,
            )?,
        })
    }

    fn verify(self, captured: &HistorianPrefix) -> Result<()> {
        if prefix_fingerprint(&captured.sources, &captured.messages)?
            != self.fingerprint
        {
            return Err(Error::Recovery(RecoveryError::SourceChanged));
        }
        Ok(())
    }

    fn capture(self, session: &Session) -> Result<HistorianPrefix> {
        if self.session != session.id {
            return Err(Error::Cancelled);
        }
        if self.revision != session.context_revision {
            return Err(Error::Conflict {
                expected: self.revision,
                actual: session.context_revision,
            });
        }
        if self.generation != session.recovery.historian_generation {
            return Err(Error::Recovery(RecoveryError::InvalidLease));
        }
        let confirmed_len =
            session.messages.len().min(session.recovery.sources.len());
        if self.confirmed_len != confirmed_len {
            return Err(Error::Recovery(RecoveryError::SourceChanged));
        }
        if self.tombstones
            != magumu_context::json_fingerprint(
                &session.recovery.deleted_sources,
            )?
        {
            return Err(Error::Recovery(RecoveryError::SourceChanged));
        }
        let sources = &session.recovery.sources[..self.end];
        if already_compartmentalized(session, sources) {
            return Err(Error::Recovery(RecoveryError::SourceChanged));
        }
        Ok(HistorianPrefix {
            sources: sources.to_vec(),
            messages: session.messages[..self.end].to_vec(),
        })
    }
}

fn already_compartmentalized(
    session: &Session,
    sources: &[SourceEntry],
) -> bool {
    session.recovery.compartments.last().is_some_and(|layer| {
        layer
            .sources
            .iter()
            .eq(sources.iter().map(|entry| &entry.reference))
    })
}

fn prefix_fingerprint(
    sources: &[SourceEntry],
    messages: &[Message],
) -> Result<u64> {
    Ok(magumu_context::json_fingerprint(&(sources, messages))?)
}

async fn capture_historian_prefix(
    client: &Client,
    runtime: &KnowledgeRuntime,
    ticket: HistorianTicket,
) -> Result<ClosedPrefix> {
    let captured = client.durable_historian_prefix(ticket).await?;
    historian_closed_prefix(runtime, ticket, captured)
}

fn historian_closed_prefix(
    runtime: &KnowledgeRuntime,
    ticket: HistorianTicket,
    captured: HistorianPrefix,
) -> Result<ClosedPrefix> {
    ticket.verify(&captured)?;
    Ok(ClosedPrefix {
        session: ticket.session.to_string(),
        revision: ticket.revision,
        sources: captured
            .sources
            .iter()
            .map(|entry| runtime.source(&entry.reference))
            .collect::<Result<_>>()?,
        text: serde_json::to_string(&captured.messages)?,
        projection_operations: vec![ticket.generation.to_string()],
    })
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
    pub(crate) fn capture_historian_prefix(
        &self,
        ticket: HistorianTicket,
    ) -> Result<HistorianPrefix> {
        if self.stopping
            || !live_sessions(&self.snapshot).any(|id| id == ticket.session)
        {
            return Err(Error::Cancelled);
        }
        let session = self
            .snapshot
            .sessions
            .get(&ticket.session)
            .ok_or(Error::Cancelled)?;
        ticket.capture(session)
    }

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
                .check_original("maintenance", source)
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
            || !matches_prefix_bytes(&session.messages[..end], &prefix.text)?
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

/// Compare the canonical JSON prefix without allocating another copy.
fn matches_prefix_bytes(messages: &[Message], text: &str) -> Result<bool> {
    struct Compare<'a> {
        remaining: &'a [u8],
        equal: bool,
    }

    impl std::io::Write for Compare<'_> {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            if self.equal {
                match self.remaining.strip_prefix(bytes) {
                    Some(tail) => self.remaining = tail,
                    None => self.equal = false,
                }
            }
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    let mut compare = Compare {
        remaining: text.as_bytes(),
        equal: true,
    };
    serde_json::to_writer(&mut compare, messages)?;
    Ok(compare.equal && compare.remaining.is_empty())
}

#[cfg(test)]
mod prefix_tests {
    use super::*;
    use proptest::prelude::*;

    fn confirmed_session(text: &str, count: usize) -> Session {
        let mut session = Session {
            id: 4,
            messages: (0..count).map(|_| Message::text("user", text)).collect(),
            summaries: Vec::new(),
            context_tokens: 0,
            context_revision: 1,
            recovery: RecoveryState::default(),
        };
        session.recovery.project.id = "project".into();
        synchronize(&mut session).unwrap();
        session
    }

    fn ticket_for(session: &Session) -> HistorianTicket {
        let plan = ready_historian_plan(session.clone()).unwrap();
        HistorianTicket::from_plan(&plan).unwrap()
    }

    proptest! {
        #[test]
        fn late_capture_uses_only_the_ticketed_confirmed_prefix(
            text in any::<String>(), count in 5usize..32,
        ) {
            let mut session = confirmed_session(&text, count);
            let ticket = ticket_for(&session);
            session.messages.push(Message::text("user", "unconfirmed"));
            let captured = ticket.capture(&session).unwrap();
            prop_assert_eq!(captured.messages.len(), count - 4);
            prop_assert_eq!(
                captured.sources.as_slice(),
                &session.recovery.sources[..count - 4],
            );
            prop_assert!(ticket.verify(&captured).is_ok());
            synchronize(&mut session).unwrap();
            prop_assert!(matches!(ticket.capture(&session),
                Err(Error::Recovery(RecoveryError::SourceChanged))));
        }

        #[test]
        fn late_capture_rejects_revision_generation_and_unversioned_changes(
            text in any::<String>(), count in 5usize..32,
        ) {
            let mut session = confirmed_session(&text, count);
            let ticket = ticket_for(&session);
            session.context_revision += 1;
            prop_assert_eq!(
                ticket.capture(&session).err(),
                Some(Error::Conflict { expected: 1, actual: 2 }),
            );
            session.context_revision -= 1;
            session.recovery.historian_generation += 1;
            prop_assert!(matches!(ticket.capture(&session),
                Err(Error::Recovery(RecoveryError::InvalidLease))));
            session.recovery.historian_generation -= 1;
            session.messages[0].content.push('!');
            let changed = ticket.capture(&session).unwrap();
            prop_assert!(matches!(ticket.verify(&changed),
                Err(Error::Recovery(RecoveryError::SourceChanged))));
            let deleted = session.recovery.sources[0].reference.message;
            session.recovery.deleted_sources.push(deleted);
            prop_assert!(matches!(ticket.capture(&session),
                Err(Error::Recovery(RecoveryError::SourceChanged))));
        }

        #[test]
        fn prefix_comparison_requires_exact_serialized_bytes(
            text in any::<String>(),
        ) {
            let messages = [Message::text("user", text)];
            let encoded = serde_json::to_string(&messages).unwrap();
            prop_assert!(matches_prefix_bytes(&messages, &encoded).unwrap());
            prop_assert!(!matches_prefix_bytes(&messages,
                &encoded[..encoded.len()-1]).unwrap());
            let with_suffix = format!("{encoded} ");
            prop_assert!(!matches_prefix_bytes(&messages, &with_suffix).unwrap());
        }
    }
}
