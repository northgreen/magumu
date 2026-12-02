//! 两条有界维护通道：付费工作顺序发布，免费条件检查独立推进
//!
//! 远端等待期间只持租约回执，不持 SQLite 借用；发布前重新校验来源和代次
use super::config::validate_config;
use super::*;
use rusqlite::OptionalExtension;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Duration,
};
use tokio_util::sync::CancellationToken;

// 与publish的事务上限一致；失败重排也占一个action，限制每轮实际检查数。
const CONDITION_BATCH: usize = 100;

struct GeneratedReply {
    reply: JobReply,
    condition_error: Option<Error>,
}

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
    /// 工作类别
    pub kind: JobKind,
    /// 总开关与分项开关的合成状态
    pub enabled: bool,
    /// 最近一次运行错误；条件批次可同时成功发布其他 note
    pub last_error: Option<Error>,
}
impl MaintenanceRunner {
    /// 复制逐项诊断快照；不执行工作或请求模型
    pub fn job_statuses(&self) -> Vec<JobStatus> {
        self.statuses.borrow().clone()
    }
    /// 同时检查运行时总开关和 kind 分项开关
    pub fn job_enabled(&self, kind: &JobKind) -> bool {
        self.enabled.get() && self.config.jobs.enabled(kind)
    }
    /// 返回运行时总开关，不代表任一分项已启用
    pub fn enabled(&self) -> bool {
        self.enabled.get()
    }
    /// 绑定项目库、主体、唯一 holder、外部能力及可替换时钟
    ///
    /// 校验配置和非空 holder，失败为 Invalid/UnknownPrice；不 spawn 定时任务
    /// model/checker 只在显式运行时调用，不能继承前台工具管理权限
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
    /// 更新总开关；停用取消在途工作，再启用创建新 token，不复活旧请求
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
    ///
    /// 驱动付费/checker 两条串行通道，shutdown 停用并取消在途 future
    /// 单周期错误保存在 job_statuses，不中止后续周期；正常关闭返回 Ok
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
        let mut interval = tokio::time::interval(Duration::from_millis(
            self.config.schedule_ms,
        ));
        interval
            .set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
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
    /// 并行推进两条到期通道并合并 handoff，任一通道失败返回该错误
    ///
    /// 另一通道已成功持久发布的结果不会回滚，可通过 publications 恢复
    pub async fn run_due(&self) -> Result<Vec<Publication>> {
        let (paid, notes) = futures_util::future::join(
            self.run_paid_due(),
            self.run_notes_due(),
        )
        .await;
        let mut publications = paid?;
        publications.extend(notes?);
        Ok(publications)
    }

    /// 免费通道拥有独立的周期戳；宿主须与付费周期并行驱动。
    ///
    /// 未到周期/分项关闭返回空；总开关关闭为 Disabled，租约丢失原样传播
    pub async fn run_notes_due(&self) -> Result<Vec<Publication>> {
        if !self.admit_due(&self.last_notes_run)?
            || !self.job_enabled(&JobKind::EvaluateNotes)
        {
            return Ok(Vec::new());
        }
        self.run(JobKind::EvaluateNotes, None)
            .await
            .map(|publication| vec![publication])
    }

    fn admit_due(&self, last_run: &Cell<Option<u64>>) -> Result<bool> {
        if !self.enabled.get() {
            return Err(Error::Disabled);
        }
        let now = self.clock.now_ms();
        if last_run.get().is_some_and(|last| {
            now.saturating_sub(last) < self.config.schedule_ms
        }) {
            return Ok(false);
        }
        last_run.set(Some(now));
        Ok(true)
    }

    /// 付费job保持发布依赖顺序，失败不短路后续工作。
    ///
    /// 无输入不发请求；租约被其他执行者占有时跳过，其他首个错误在本轮后返回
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
                // 无输入不申请付费租约；每job重新读取以保留发布依赖顺序。
                let entries = match self.store.list(&self.principal) {
                    Ok(entries) => entries,
                    Err(error) => {
                        results.push(Err(error));
                        continue;
                    }
                };
                let memories = entries
                    .iter()
                    .filter(|entry| {
                        entry.state == EntryState::Active
                            && matches!(entry.kind, EntryKind::Memory(_))
                    })
                    .count();
                let minimum = if kind == JobKind::Deduplicate { 2 } else { 1 };
                if memories < minimum {
                    continue;
                }
                results.push(self.run(kind, None).await);
            }
        }
        results
    }

    /// 显式运行 kind：Historian 必须且仅它可以携带闭合 prefix
    ///
    /// 获取租约、预留费用、生成和事务发布；费用取消不退款
    /// Disabled/Cancelled/LeaseLost/Budget 保持明确分类；future 丢弃也释放租约
    /// 普通 checker 错误逐 note 退避并保留诊断，不丢弃同批成功结果
    pub async fn run(
        &self,
        kind: JobKind,
        prefix: Option<ClosedPrefix>,
    ) -> Result<Publication> {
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
            status.last_error = match &result {
                Ok((_, condition_error)) => condition_error.clone(),
                Err(error) => Some(error.clone()),
            };
        }
        result.map(|(publication, _)| publication)
    }

    async fn run_enabled(
        &self,
        kind: JobKind,
        prefix: Option<ClosedPrefix>,
    ) -> Result<(Publication, Option<Error>)> {
        if kind != JobKind::EvaluateNotes
            && self
                .config
                .task_models
                .route(&kind)
                .candidates(&self.config.model)
                .is_err()
        {
            return Err(Error::Invalid("维护模型未指定".into()));
        }
        if (kind == JobKind::Historian) != prefix.is_some() {
            return Err(Error::Invalid(
                "只有Historian接受且必须提供闭合前缀".into(),
            ));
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
        let result =
            self.run_leased(kind, prefix, &lease, cancel.clone()).await;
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
    ) -> Result<(Publication, Option<Error>)> {
        let entries: Vec<_> = self
            .store
            .list(&self.principal)?
            .into_iter()
            .filter(|entry| crate::store::searchable(&entry.state))
            .collect();
        let sources = request_sources(&entries, prefix.as_ref());
        self.store.authorize(
            &self.store.db.borrow(),
            &self.principal,
            &sources,
        )?;
        if kind == JobKind::Historian && prefix.is_none() {
            return Err(Error::Invalid("Historian需要闭合前缀".into()));
        }
        let request = JobRequest {
            thinking: None,
            kind: kind.clone(),
            model: self.config.model.clone(),
            entries,
            prefix: prefix.clone(),
            max_tokens: self.config.max_request_tokens,
            tool_allowlist: Vec::new(),
        };
        let (generated, reserved_tokens, reserved_money_micros) =
            self.execute_routed(request, lease, cancel.clone()).await?;
        let GeneratedReply {
            mut reply,
            condition_error,
        } = generated;
        if !self.enabled.get() || cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        if reply
            .usage
            .input_tokens
            .checked_add(reply.usage.output_tokens)
            .is_none_or(|tokens| tokens > self.config.max_request_tokens)
        {
            return Err(Error::Budget);
        }
        validate_prefix(&prefix, &reply.actions)?;
        // 派生知识必须保留实际模型输入的证据，模型不能主动丢弃依赖锚点
        for action in &mut reply.actions {
            if let MaintenanceAction::Primer(draft)
            | MaintenanceAction::Deduplicate { draft, .. } = action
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
        Ok((publication, condition_error))
    }

    async fn execute_routed(
        &self,
        request: JobRequest,
        lease: &JobLease,
        cancel: CancellationToken,
    ) -> Result<(GeneratedReply, u64, u64)> {
        if request.kind == JobKind::EvaluateNotes {
            return self
                .execute(request, lease, cancel)
                .await
                .map(|reply| (reply, 0, 0));
        }
        let route = self.config.task_models.route(&request.kind);
        let mut first_error = None;
        let mut tokens = 0u64;
        let mut money = 0u64;
        for model in route.candidates(&self.config.model)? {
            if !self.enabled.get() || cancel.is_cancelled() {
                return Err(Error::Cancelled);
            }
            let prefix = request.prefix.as_ref();
            let sources = request_sources(&request.entries, prefix);
            self.store.authorize(
                &self.store.db.borrow(),
                &self.principal,
                &sources,
            )?;
            // 每次实际尝试单独持久预留；失败的请求也可能已经产生费用。
            let (reserved, price) = self.reserve()?;
            tokens = tokens.checked_add(reserved).ok_or(Error::Budget)?;
            money = money.checked_add(price).ok_or(Error::Budget)?;
            let mut attempt = request.clone();
            attempt.model = model;
            attempt.thinking = route.thinking.clone();
            let result = self.execute(attempt, lease, cancel.clone()).await;
            let (retry_tokens, retry_money) =
                self.model.take_retry_reservations();
            tokens = tokens.checked_add(retry_tokens).ok_or(Error::Budget)?;
            money = money.checked_add(retry_money).ok_or(Error::Budget)?;
            match result {
                Ok(reply) => return Ok((reply, tokens, money)),
                Err(error @ Error::Model(_)) => {
                    first_error.get_or_insert(error);
                }
                Err(error) => return Err(error),
            }
        }
        Err(first_error
            .unwrap_or_else(|| Error::Invalid("任务模型候选为空".into())))
    }

    async fn execute(
        &self,
        request: JobRequest,
        lease: &JobLease,
        cancel: CancellationToken,
    ) -> Result<GeneratedReply> {
        let work = self.generate(request, cancel.clone());
        tokio::pin!(work);
        let mut heartbeat = tokio::time::interval(Duration::from_millis(
            self.config.lease_ms / 3,
        ));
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
    async fn generate(
        &self,
        request: JobRequest,
        cancel: CancellationToken,
    ) -> Result<GeneratedReply> {
        if request.kind != JobKind::EvaluateNotes {
            return self.model.generate(request, cancel).await.map(|reply| {
                GeneratedReply {
                    reply,
                    condition_error: None,
                }
            });
        }
        let checker = self
            .checker
            .as_ref()
            .ok_or_else(|| Error::Invalid("缺少外部条件检查器".into()))?;
        let mut actions = Vec::new();
        let mut condition_error = None;
        for entry in self.condition_batch(request.entries)? {
            if cancel.is_cancelled() {
                return Err(Error::Cancelled);
            }
            let action = match self
                .condition_action(checker.as_ref(), &entry, cancel.clone())
                .await
            {
                Ok(action) => action,
                Err(
                    error @ (Error::Cancelled
                    | Error::LeaseLost
                    | Error::Disabled),
                ) => {
                    return Err(error);
                }
                Err(error) => {
                    // 持久化退避参与下一轮排序，永久失败的note不占据批次首部。
                    condition_error.get_or_insert(error);
                    MaintenanceAction::ScheduleCondition {
                        id: entry.id,
                        revision: entry.revision,
                        next_check_ms: self
                            .clock
                            .now_ms()
                            .saturating_add(self.config.schedule_ms),
                    }
                }
            };
            actions.push(action);
        }
        Ok(GeneratedReply {
            reply: JobReply {
                actions,
                usage: Usage {
                    input_tokens: 0,
                    output_tokens: 0,
                },
            },
            condition_error,
        })
    }

    /// 未检查者先行，其后按持久化到期时间/id公平推进；重启不丢轮次。
    fn condition_batch(&self, entries: Vec<Entry>) -> Result<Vec<Entry>> {
        let mut due = Vec::new();
        let db = self.store.db.borrow();
        for entry in entries {
            if entry.state != EntryState::Pending {
                continue;
            }
            if !matches!(
                &entry.kind,
                EntryKind::Note {
                    condition: Some(_),
                    ..
                }
            ) {
                continue;
            }
            let next_check: u64 = db
                .query_row(
                    "SELECT next_check FROM condition_checks WHERE id=?1 AND revision=?2",
                    rusqlite::params![entry.id, entry.revision],
                    |row| row.get(0),
                )
                .optional()?
                .unwrap_or(0);
            if next_check <= self.clock.now_ms() {
                due.push((next_check, entry));
            }
        }
        due.sort_by_key(|(next_check, entry)| (*next_check, entry.id));
        Ok(due
            .into_iter()
            .take(CONDITION_BATCH)
            .map(|(_, entry)| entry)
            .collect())
    }

    async fn condition_action(
        &self,
        checker: &dyn ConditionChecker,
        entry: &Entry,
        cancel: CancellationToken,
    ) -> Result<MaintenanceAction> {
        let EntryKind::Note {
            condition: Some(condition),
            ..
        } = &entry.kind
        else {
            return Err(Error::Invalid("条件批次包含非smart note".into()));
        };
        let observation =
            checker.check(Condition::parse(condition)?, cancel).await?;
        if let Some(evidence) = observation.evidence {
            if evidence.trim().is_empty() || evidence.len() > 262_144 {
                return Err(Error::Invalid("维护结果需要有界非空证据".into()));
            }
            return Ok(MaintenanceAction::Surface {
                id: entry.id,
                revision: entry.revision,
                evidence,
            });
        }
        let now = self.clock.now_ms();
        if observation.next_check_ms <= now
            || observation.next_check_ms > now.saturating_add(31_622_400_000)
        {
            return Err(Error::Invalid(
                "condition next_check必须在未来一年内".into(),
            ));
        }
        Ok(MaintenanceAction::ScheduleCondition {
            id: entry.id,
            revision: entry.revision,
            next_check_ms: observation.next_check_ms,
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
fn request_sources(
    entries: &[Entry],
    prefix: Option<&ClosedPrefix>,
) -> Vec<SourceRef> {
    let mut sources: Vec<_> = entries
        .iter()
        .flat_map(|entry| entry.sources.clone())
        .collect();
    if let Some(prefix) = prefix {
        sources.extend(prefix.sources.clone());
    }
    sources
}
fn validate_prefix(
    prefix: &Option<ClosedPrefix>,
    actions: &[MaintenanceAction],
) -> Result<()> {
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
