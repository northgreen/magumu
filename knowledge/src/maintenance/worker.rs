use super::config::validate_config;
use super::*;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Duration,
};
use tokio_util::sync::CancellationToken;

/// 取消状态属于维护器，不属于模型；关闭会立即唤醒在途select并丢弃实际模型future
pub struct MaintenanceRunner {
    pub(super) store: KnowledgeStore,
    principal: String,
    holder: String,
    model: Rc<dyn MaintenanceModel>,
    checker: Option<Rc<dyn ConditionChecker>>,
    pub(super) clock: Rc<dyn Clock>,
    pub(super) config: MaintenanceConfig,
    enabled: Cell<bool>,
    cancel: RefCell<CancellationToken>,
    last_run: Cell<Option<u64>>,
    last_notes_run: Cell<Option<u64>>,
    statuses: RefCell<Vec<JobStatus>>,
}
/// 每项工作保留最近一次结果；禁用任务不获取租约、不预留费用。
#[derive(Clone, Debug, ComponentValue)]
#[component_value(name = "knowledge.job_status", version = 1)]
pub struct JobStatus {
    pub kind: JobKind,
    pub enabled: bool,
    pub last_error: Option<Error>,
}
impl MaintenanceRunner {
    pub fn job_statuses(&self) -> Vec<JobStatus> {
        self.statuses.borrow().clone()
    }
    pub fn job_enabled(&self, kind: &JobKind) -> bool {
        self.enabled.get() && self.config.jobs.enabled(kind)
    }
    pub fn enabled(&self) -> bool {
        self.enabled.get()
    }
    pub fn new(
        store: KnowledgeStore,
        principal: String,
        holder: String,
        model: Rc<dyn MaintenanceModel>,
        checker: Option<Rc<dyn ConditionChecker>>,
        clock: Rc<dyn Clock>,
        config: MaintenanceConfig,
    ) -> Result<Self> {
        validate_config(&config)?;
        if holder.is_empty() {
            return Err(Error::Invalid("空租约holder".into()));
        }
        Ok(Self {
            store,
            principal,
            holder,
            model,
            checker,
            clock,
            enabled: Cell::new(config.enabled),
            cancel: RefCell::new(CancellationToken::new()),
            last_run: Cell::new(None),
            last_notes_run: Cell::new(None),
            statuses: RefCell::new(
                [
                    JobKind::Verify,
                    JobKind::Deduplicate,
                    JobKind::ExtractPrimer,
                    JobKind::EvaluateNotes,
                    JobKind::Historian,
                ]
                .into_iter()
                .map(|kind| JobStatus {
                    enabled: config.enabled && config.jobs.enabled(&kind),
                    kind,
                    last_error: None,
                })
                .collect(),
            ),
            config,
        })
    }
    pub fn set_enabled(&self, enabled: bool) {
        self.enabled.set(enabled);
        for status in self.statuses.borrow_mut().iter_mut() {
            status.enabled = enabled && self.config.jobs.enabled(&status.kind);
        }
        if !enabled {
            self.cancel.borrow().cancel();
        }
        if enabled && self.cancel.borrow().is_cancelled() {
            *self.cancel.borrow_mut() = CancellationToken::new();
        }
    }
    /// 显式宿主调用；不在构造、安装、查询或draw时自动创建定时器
    pub async fn serve(&self, shutdown: CancellationToken) -> Result<()> {
        // 两条有界串行通道，模型在途不占用下一轮checker；不逐tick生成任务。
        futures_util::future::join(
            self.serve_lane(shutdown.clone(), false),
            self.serve_lane(shutdown, true),
        )
        .await;
        Ok(())
    }

    async fn serve_lane(&self, shutdown: CancellationToken, notes: bool) {
        let mut interval = tokio::time::interval(Duration::from_millis(self.config.schedule_ms));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                biased;
                _ = shutdown.cancelled() => {
                    self.set_enabled(false);
                    return;
                }
                _ = interval.tick() => {
                    if self.enabled.get() {
                        tokio::select! {
                            biased;
                            _ = shutdown.cancelled() => {
                                self.set_enabled(false);
                                return;
                            }
                            result = async {
                                if notes {
                                    self.run_notes_due().await
                                } else {
                                    self.run_paid_due().await
                                }
                            } => {
                                // 单次失败已保存在逐job状态，不终止后续调度。
                                let _ = result;
                            }
                        }
                    }
                }
            }
        }
    }
    pub async fn run_due(&self) -> Result<Vec<Publication>> {
        let (paid, notes) =
            futures_util::future::join(self.run_paid_due(), self.run_notes_due()).await;
        let mut publications = paid?;
        publications.extend(notes?);
        Ok(publications)
    }

    /// 免费通道拥有独立的周期戳；宿主须与付费周期并行驱动。
    pub async fn run_notes_due(&self) -> Result<Vec<Publication>> {
        if !self.admit_due(&self.last_notes_run)? || !self.job_enabled(&JobKind::EvaluateNotes) {
            return Ok(Vec::new());
        }
        self.run(JobKind::EvaluateNotes, None)
            .await
            .map(|publication| vec![publication])
            .or_else(|error| match error {
                Error::LeaseLost => Ok(Vec::new()),
                error => Err(error),
            })
    }

    fn admit_due(&self, last_run: &Cell<Option<u64>>) -> Result<bool> {
        if !self.enabled.get() {
            return Err(Error::Disabled);
        }
        let now = self.clock.now_ms();
        if last_run
            .get()
            .is_some_and(|last| now.saturating_sub(last) < self.config.schedule_ms)
        {
            return Ok(false);
        }
        last_run.set(Some(now));
        Ok(true)
    }

    /// 付费job保持发布依赖顺序，失败不短路后续工作。
    pub async fn run_paid_due(&self) -> Result<Vec<Publication>> {
        if !self.admit_due(&self.last_run)? {
            return Ok(Vec::new());
        }
        let paid = self.run_paid_jobs().await;
        let mut results = Vec::new();
        let mut first_error = None;
        for result in paid {
            match result {
                Ok(publication) => results.push(publication),
                Err(Error::LeaseLost) => {}
                Err(error) => {
                    first_error.get_or_insert(error);
                }
            }
        }
        match first_error {
            Some(error) => Err(error),
            None => Ok(results),
        }
    }

    async fn run_paid_jobs(&self) -> Vec<Result<Publication>> {
        let mut results = Vec::new();
        for kind in [
            JobKind::Verify,
            JobKind::Deduplicate,
            JobKind::ExtractPrimer,
        ] {
            if !self.enabled.get() {
                break;
            }
            if self.job_enabled(&kind) {
                results.push(self.run(kind, None).await);
            }
        }
        results
    }

    pub async fn run(&self, kind: JobKind, prefix: Option<ClosedPrefix>) -> Result<Publication> {
        if !self.job_enabled(&kind) {
            return Err(Error::Disabled);
        }
        let result = self.run_enabled(kind.clone(), prefix).await;
        if let Some(status) = self
            .statuses
            .borrow_mut()
            .iter_mut()
            .find(|s| s.kind == kind)
        {
            status.last_error = result.as_ref().err().cloned();
        }
        result
    }

    async fn run_enabled(
        &self,
        kind: JobKind,
        prefix: Option<ClosedPrefix>,
    ) -> Result<Publication> {
        if kind != JobKind::EvaluateNotes && self.config.model.is_empty() {
            return Err(Error::Invalid("维护模型未指定".into()));
        }
        if (kind == JobKind::Historian) != prefix.is_some() {
            return Err(Error::Invalid("只有Historian接受且必须提供闭合前缀".into()));
        }
        let cancel = self.cancel.borrow().child_token();
        let lease = self.store.acquire_lease(
            kind.key(),
            &self.holder,
            self.clock.now_ms(),
            self.config.lease_ms,
        )?;
        let _guard = RunningLease {
            store: self.store.clone(),
            lease: lease.clone(),
            cancel: cancel.clone(),
        };
        let result = self.run_leased(kind, prefix, &lease, cancel.clone()).await;
        cancel.cancel();
        self.store.release_lease(&lease)?;
        result
    }

    async fn run_leased(
        &self,
        kind: JobKind,
        prefix: Option<ClosedPrefix>,
        lease: &JobLease,
        cancel: CancellationToken,
    ) -> Result<Publication> {
        let entries: Vec<_> = self
            .store
            .list(&self.principal)?
            .into_iter()
            .filter(|entry| crate::store::searchable(&entry.state))
            .collect();
        let sources = request_sources(&entries, prefix.as_ref());
        self.store
            .authorize(&self.store.db.borrow(), &self.principal, &sources)?;
        if kind == JobKind::Historian && prefix.is_none() {
            return Err(Error::Invalid("Historian需要闭合前缀".into()));
        }
        let (reserved_tokens, reserved_money_micros) = if kind == JobKind::EvaluateNotes {
            (0, 0)
        } else {
            self.reserve()?
        };
        let request = JobRequest {
            kind: kind.clone(),
            model: self.config.model.clone(),
            entries,
            prefix: prefix.clone(),
            max_tokens: reserved_tokens,
            tool_allowlist: Vec::new(),
        };
        let mut reply = self.execute(request, lease, cancel.clone()).await?;
        if !self.enabled.get() || cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        if reply
            .usage
            .input_tokens
            .checked_add(reply.usage.output_tokens)
            .is_none_or(|tokens| tokens > reserved_tokens)
        {
            return Err(Error::Budget);
        }
        validate_prefix(&prefix, &reply.actions)?;
        // 派生知识必须保留实际模型输入的证据，模型不能主动丢弃依赖锚点
        for action in &mut reply.actions {
            if let MaintenanceAction::Primer(draft) | MaintenanceAction::Deduplicate { draft, .. } =
                action
            {
                for source in &sources {
                    if !draft.sources.contains(source) {
                        draft.sources.push(source.clone());
                    }
                }
            }
        }
        let publication = Publication {
            lease: lease.clone(),
            sources,
            actions: reply.actions,
            usage: reply.usage,
            reserved_tokens,
            reserved_money_micros,
        };
        self.store.publish(
            &self.principal,
            kind,
            publication.clone(),
            self.clock.now_ms(),
        )?;
        Ok(publication)
    }

    async fn execute(
        &self,
        request: JobRequest,
        lease: &JobLease,
        cancel: CancellationToken,
    ) -> Result<JobReply> {
        let work = self.generate(request, cancel.clone());
        tokio::pin!(work);
        let mut heartbeat = tokio::time::interval(Duration::from_millis(self.config.lease_ms / 3));
        loop {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(Error::Cancelled),
                _ = heartbeat.tick() => {
                    if let Err(error) = self.store.heartbeat(
                        lease, self.clock.now_ms(), self.config.lease_ms,
                    ) {
                        cancel.cancel();
                        return Err(error);
                    }
                }
                reply = &mut work => return reply,
            }
        }
    }
    async fn generate(&self, request: JobRequest, cancel: CancellationToken) -> Result<JobReply> {
        if request.kind != JobKind::EvaluateNotes {
            return self.model.generate(request, cancel).await;
        }
        let checker = self
            .checker
            .as_ref()
            .ok_or_else(|| Error::Invalid("缺少外部条件检查器".into()))?;
        let mut actions = Vec::new();
        for entry in request.entries {
            if entry.state != EntryState::Pending {
                continue;
            }
            let EntryKind::Note {
                condition: Some(condition),
                ..
            } = entry.kind
            else {
                continue;
            };
            if !self
                .store
                .condition_due(entry.id, entry.revision, self.clock.now_ms())?
            {
                continue;
            }
            let observation = checker
                .check(Condition::parse(&condition)?, cancel.clone())
                .await?;
            if let Some(evidence) = observation.evidence {
                actions.push(MaintenanceAction::Surface {
                    id: entry.id,
                    revision: entry.revision,
                    evidence,
                });
            } else {
                if observation.next_check_ms <= self.clock.now_ms()
                    || observation.next_check_ms
                        > self.clock.now_ms().saturating_add(31_622_400_000)
                {
                    return Err(Error::Invalid(
                        "condition next_check必须在未来一年内".into(),
                    ));
                }
                actions.push(MaintenanceAction::ScheduleCondition {
                    id: entry.id,
                    revision: entry.revision,
                    next_check_ms: observation.next_check_ms,
                });
            }
        }
        Ok(JobReply {
            actions,
            usage: Usage {
                input_tokens: 0,
                output_tokens: 0,
            },
        })
    }
}
impl Drop for MaintenanceRunner {
    fn drop(&mut self) {
        self.cancel.get_mut().cancel();
    }
}
struct RunningLease {
    store: KnowledgeStore,
    lease: JobLease,
    cancel: CancellationToken,
}
impl Drop for RunningLease {
    fn drop(&mut self) {
        self.cancel.cancel();
        // 丢弃调用future也要取消实际工作；租约最坏情况由期限回收
        let _ = self.store.release_lease(&self.lease);
    }
}
fn request_sources(entries: &[Entry], prefix: Option<&ClosedPrefix>) -> Vec<SourceRef> {
    let mut sources: Vec<_> = entries
        .iter()
        .flat_map(|entry| entry.sources.clone())
        .collect();
    if let Some(prefix) = prefix {
        sources.extend(prefix.sources.clone());
    }
    sources
}
fn validate_prefix(prefix: &Option<ClosedPrefix>, actions: &[MaintenanceAction]) -> Result<()> {
    if prefix.is_some() && actions.len() != 1 {
        return Err(Error::Invalid(
            "Historian必须发布一个非空分层摘要候选".into(),
        ));
    }
    for action in actions {
        if let MaintenanceAction::History { prefix: result, .. } = action {
            let Some(expected) = prefix else {
                return Err(Error::Denied);
            };
            if result != expected {
                return Err(Error::Conflict);
            }
        }
    }
    Ok(())
}
