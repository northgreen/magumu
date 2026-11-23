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
}
impl MaintenanceRunner {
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
            config,
            cancel: RefCell::new(CancellationToken::new()),
            last_run: Cell::new(None),
        })
    }
    pub fn set_enabled(&self, enabled: bool) {
        self.enabled.set(enabled);
        if !enabled {
            self.cancel.borrow().cancel();
        }
        if enabled && self.cancel.borrow().is_cancelled() {
            *self.cancel.borrow_mut() = CancellationToken::new();
        }
    }
    /// 显式宿主调用；不在构造、安装、查询或draw时自动创建定时器
    pub async fn serve(&self, shutdown: CancellationToken) -> Result<()> {
        let mut interval = tokio::time::interval(Duration::from_millis(self.config.schedule_ms));
        loop {
            tokio::select! {
                _ = shutdown.cancelled() => {
                    self.set_enabled(false);
                    return Ok(());
                }
                _ = interval.tick() => {
                    if self.enabled.get() {
                        tokio::select! {
                            _ = shutdown.cancelled() => {
                                self.set_enabled(false);
                                return Ok(());
                            }
                            result = self.run_due() => { result?; }
                        }
                    }
                }
            }
        }
    }
    pub async fn run_due(&self) -> Result<Vec<Publication>> {
        let now = self.clock.now_ms();
        if self
            .last_run
            .get()
            .is_some_and(|last| now.saturating_sub(last) < self.config.schedule_ms)
        {
            return Ok(Vec::new());
        }
        if !self.enabled.get() {
            return Err(Error::Disabled);
        }
        if self.config.model.is_empty() {
            return Err(Error::Invalid("维护模型未指定".into()));
        }
        self.last_run.set(Some(now));
        let mut results = Vec::new();
        for kind in [
            JobKind::Verify,
            JobKind::Deduplicate,
            JobKind::ExtractPrimer,
            JobKind::EvaluateNotes,
        ] {
            match self.run(kind, None).await {
                Ok(publication) => results.push(publication),
                Err(Error::LeaseLost) => continue,
                Err(error) => return Err(error),
            }
        }
        Ok(results)
    }

    pub async fn run(&self, kind: JobKind, prefix: Option<ClosedPrefix>) -> Result<Publication> {
        if !self.enabled.get() {
            return Err(Error::Disabled);
        }
        if self.config.model.is_empty() {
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
