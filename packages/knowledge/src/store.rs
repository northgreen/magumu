//! 同步 SQLite 权威：项目隔离、来源授权、CAS 与知识状态原子发布
//!
//! 写入在 BEGIN IMMEDIATE 内重验旧值和新来源；事务及 RefCell 借用不跨 await
use crate::*;
use rusqlite::{
    Connection, OptionalExtension, Transaction, TransactionBehavior, params,
};
use std::{cell::RefCell, path::Path, rc::Rc};

/// 单个项目库可被多进程打开；Rc仅共享当前LocalSet的连接，事务不跨await
#[derive(Clone)]
pub struct KnowledgeStore {
    pub(crate) db: Rc<RefCell<Connection>>,
    pub(crate) project: ProjectIdentity,
    pub(crate) authority: Rc<dyn SourceAuthority>,
}

impl KnowledgeStore {
    /// 可信宿主的共享事实证据清单；不返回正文，不是模型可调用的授权门面。
    pub fn project_evidence(&self) -> Result<Vec<SourceRef>> {
        let db = self.db.borrow();
        let mut query =
            db.prepare("SELECT payload FROM entries ORDER BY id")?;
        let rows = query.query_map([], |row| row.get::<_, String>(0))?;
        let mut sources = Vec::new();
        for row in rows {
            let entry: Entry = serde_json::from_str(&row?)?;
            if matches!(
                entry.kind,
                EntryKind::Memory(_) | EntryKind::Primer { .. }
            ) && searchable(&entry.state)
            {
                sources.extend(entry.sources);
            }
        }
        let mut index = 0;
        while index < sources.len() {
            for source in crate::originals::dependencies(&db, &sources[index])?
            {
                if !sources.contains(&source) {
                    sources.push(source);
                }
            }
            index += 1;
        }
        Ok(sources)
    }
    /// 打开 path 并初始化 schema，绑定持久项目身份和实时来源权威
    ///
    /// 空身份返回 Invalid，已有其他项目身份返回 Denied；SQLite 失败为 Storage
    /// 克隆句柄共享同一 LocalSet 连接，不创建后台任务或替调用者授予权限
    ///
    /// ```
    /// use magumu_knowledge::{
    ///     KnowledgeStore, ProjectIdentity, SourceAuthority, SourceRef,
    /// };
    /// use std::{path::Path, rc::Rc};
    ///
    /// struct Deny;
    /// impl SourceAuthority for Deny {
    ///     fn permits(&self, _: &str, _: &SourceRef) -> bool {
    ///         false
    ///     }
    /// }
    /// let store = KnowledgeStore::open(
    ///     Path::new(":memory:"),
    ///     ProjectIdentity {
    ///         repository: "demo".into(),
    ///         scope: "local".into(),
    ///     },
    ///     Rc::new(Deny),
    /// ).unwrap();
    /// assert!(store.list("host").unwrap().is_empty());
    /// ```
    pub fn open(
        path: &Path,
        project: ProjectIdentity,
        authority: Rc<dyn SourceAuthority>,
    ) -> Result<Self> {
        if project.repository.is_empty() || project.scope.is_empty() {
            return Err(Error::Invalid("项目身份不能为空".into()));
        }
        let db = Connection::open(path)?;
        schema::initialize(&db)?;
        let identity = serde_json::to_string(&project)?;
        db.execute("INSERT OR IGNORE INTO project VALUES(1,?1)", [&identity])?;
        let stored: String = db.query_row(
            "SELECT identity FROM project WHERE singleton=1",
            [],
            |row| row.get(0),
        )?;
        if stored != identity {
            return Err(Error::Denied);
        }
        Ok(Self {
            db: Rc::new(RefCell::new(db)),
            project,
            authority,
        })
    }

    /// 以 principal 的当前来源权限发布 draft，返回新 ID 和初始 revision
    ///
    /// 正文/来源不合法为 Invalid，权限或墓碑失败为 Denied/DeletedSource
    /// 插入、修订历史和全文索引在同一事务内提交，失败不发布半条知识
    pub fn write(&self, principal: &str, draft: Draft) -> Result<Entry> {
        let mut db = self.db.borrow_mut();
        let tx =
            db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        self.validate_draft(&tx, principal, &draft)?;
        let entry = crate::mutations::insert_draft(&tx, &draft)?;
        tx.commit()?;
        Ok(entry)
    }

    /// 读取 id 的当前版本并逐来源实时授权；不按归档状态过滤
    ///
    /// 缺失为 NotFound，权限或墓碑失败保留 Denied/DeletedSource
    pub fn get(&self, principal: &str, id: u64) -> Result<Entry> {
        let db = self.db.borrow();
        let entry = load(&db, id)?;
        self.authorize(&db, principal, &entry.sources)?;
        Ok(entry)
    }

    /// 按 ID 返回 principal 可读的所有状态条目；无权限/已删来源条目被跳过
    ///
    /// 数据库及 payload 解码错误仍返回失败，不把损坏误当成空结果
    pub fn list(&self, principal: &str) -> Result<Vec<Entry>> {
        let db = self.db.borrow();
        let mut statement =
            db.prepare("SELECT payload FROM entries ORDER BY id")?;
        let rows = statement.query_map([], |row| row.get::<_, String>(0))?;
        let mut entries = Vec::new();
        for row in rows {
            let entry: Entry = serde_json::from_str(&row?)?;
            if self.authorize(&db, principal, &entry.sources).is_ok() {
                entries.push(entry);
            }
        }
        Ok(entries)
    }

    /// 用 expected 修订替换 id 的正文和证据，返回递增后的条目
    ///
    /// 同时授权旧/新来源，类型不可变；note 重置初态，验证重置为 Unverified
    /// 过期或被合并条目返回 Conflict；索引失效与修订记录原子提交
    pub fn update(
        &self,
        principal: &str,
        id: u64,
        expected: u64,
        draft: Draft,
    ) -> Result<Entry> {
        let mut db = self.db.borrow_mut();
        let tx =
            db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut entry = self.checked(&tx, principal, id, expected)?;
        self.validate_draft(&tx, principal, &draft)?;
        if std::mem::discriminant(&entry.kind)
            != std::mem::discriminant(&draft.kind)
        {
            return Err(Error::Invalid("不可变更知识类型".into()));
        }
        entry.kind = draft.kind;
        if matches!(entry.kind, EntryKind::Note { .. }) {
            entry.state = initial_state(&entry.kind);
        }
        entry.content = draft.content;
        entry.sources = draft.sources;
        entry.verification = Verification::Unverified;
        entry.revision += 1;
        persist(&tx, &entry)?;
        tx.commit()?;
        Ok(entry)
    }

    /// 在 expected 修订上切换生命周期状态，返回递增修订
    ///
    /// 不合法的类型/状态组合为 Invalid，Superseded 仅由 merge 发布
    /// 过期修订为 Conflict，提交前仍复核 principal 对来源的权限
    pub fn transition(
        &self,
        principal: &str,
        id: u64,
        expected: u64,
        state: EntryState,
    ) -> Result<Entry> {
        let mut entries =
            self.transition_many(principal, &[(id, expected)], state)?;
        Ok(entries.remove(0))
    }

    /// 批量生命周期转换，全体CAS与实时授权在同一写事务内验证。
    /// 任一目标重复、失效或越权时全部回滚；上限50条，不重试写入。
    pub fn transition_many(
        &self,
        principal: &str,
        targets: &[(u64, u64)],
        state: EntryState,
    ) -> Result<Vec<Entry>> {
        let mut seen = std::collections::BTreeSet::new();
        if targets.is_empty()
            || targets.len() > 50
            || targets.iter().any(|(id, revision)| {
                *id == 0 || *revision == 0 || !seen.insert(*id)
            })
        {
            return Err(Error::Invalid(
                "需要1..=50个唯一id及预期revision".into(),
            ));
        }
        if matches!(state, EntryState::Superseded(_)) {
            return Err(Error::Invalid("supersede仅通过merge发布".into()));
        }
        let mut db = self.db.borrow_mut();
        let tx =
            db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut entries = Vec::with_capacity(targets.len());
        for (id, revision) in targets {
            let mut entry = self.checked(&tx, principal, *id, *revision)?;
            validate_state(&entry.kind, &state)?;
            entry.state = state.clone();
            entry.revision += 1;
            persist(&tx, &entry)?;
            entries.push(entry);
        }
        tx.commit()?;
        Ok(entries)
    }

    /// 合并和旧事实supersede处于同一写事务；任一revision过期全体不变
    ///
    /// originals 是 (ID, expected revision)，draft 是合并事实；返回新条目
    /// 非事实/不足两个/重复 ID 返回 Invalid，来源权限与墓碑错误原样保留
    pub fn merge(
        &self,
        principal: &str,
        originals: Vec<(u64, u64)>,
        draft: Draft,
    ) -> Result<Entry> {
        let mut db = self.db.borrow_mut();
        let tx =
            db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let merged = crate::mutations::merge_in_transaction(
            self, &tx, principal, &originals, draft,
        )?;
        tx.commit()?;
        Ok(merged)
    }

    /// 删除来源同时撤除所有依赖知识；墓碑按稳定身份覆盖未来的revision
    ///
    /// principal 须获 source 所属项目的实时许可，否则 Denied
    /// 递归依赖、原文索引和知识清理同事务提交；不承诺擦除 SQLite 物理页
    pub fn delete_source(
        &self,
        principal: &str,
        source: &SourceRef,
    ) -> Result<()> {
        if source.project != self.project
            || !self.authority.permits(principal, source)
        {
            return Err(Error::Denied);
        }
        let mut db = self.db.borrow_mut();
        let tx =
            db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let key = source_key(source)?;
        let affected = {
            let mut query = tx.prepare(
                "WITH RECURSIVE affected(source) AS (SELECT ?1 UNION \
                 SELECT d.source FROM original_dependencies d JOIN affected a \
                 ON d.dependency=a.source) SELECT source FROM affected",
            )?;
            query
                .query_map([&key], |row| row.get::<_, String>(0))?
                .collect::<std::result::Result<Vec<_>, _>>()?
        };
        for key in affected {
            tx.execute("INSERT OR IGNORE INTO tombstones VALUES(?1)", [&key])?;
            tx.execute("DELETE FROM originals WHERE source=?1", [&key])?;
            tx.execute("DELETE FROM original_fts WHERE source=?1", [&key])?;
            crate::mutations::delete_dependents(&tx, &key)?;
        }
        tx.commit()?;
        Ok(())
    }

    /// 修订读取同时校验当前来源和历史来源，更新不得扩大历史可见域
    ///
    /// 返回 id 的修订升序；任何历史版本来源被拒绝时整个读取返回错误
    pub fn revisions(&self, principal: &str, id: u64) -> Result<Vec<Entry>> {
        self.get(principal, id)?;
        let db = self.db.borrow();
        let mut statement = db.prepare(
            "SELECT payload FROM revisions WHERE id=?1 ORDER BY revision",
        )?;
        let rows = statement.query_map([id], |row| row.get::<_, String>(0))?;
        let mut entries = Vec::new();
        for row in rows {
            let entry: Entry = serde_json::from_str(&row?)?;
            self.authorize(&db, principal, &entry.sources)?;
            entries.push(entry);
        }
        Ok(entries)
    }

    pub(crate) fn checked(
        &self,
        db: &Connection,
        principal: &str,
        id: u64,
        revision: u64,
    ) -> Result<Entry> {
        let entry = load(db, id)?;
        self.authorize(db, principal, &entry.sources)?;
        if entry.revision != revision {
            return Err(Error::Conflict);
        }
        if matches!(entry.state, EntryState::Superseded(_)) {
            return Err(Error::Conflict);
        }
        Ok(entry)
    }

    pub(crate) fn authorize(
        &self,
        db: &Connection,
        principal: &str,
        sources: &[SourceRef],
    ) -> Result<()> {
        for source in sources {
            if source.project != self.project
                || !self.authority.permits(principal, source)
            {
                return Err(Error::Denied);
            }
            let deleted: bool = db.query_row(
                "SELECT EXISTS(SELECT 1 FROM tombstones WHERE source=?1)",
                [source_key(source)?],
                |row| row.get(0),
            )?;
            if deleted {
                return Err(Error::DeletedSource);
            }
        }
        Ok(())
    }

    pub(crate) fn validate_draft(
        &self,
        db: &Connection,
        principal: &str,
        draft: &Draft,
    ) -> Result<()> {
        if draft.content.trim().is_empty()
            || draft.content.len() > 262_144
            || draft.sources.is_empty()
            || draft.sources.len() > 256
        {
            return Err(Error::Invalid(
                "正文需为1..262144字节并提供证据来源".into(),
            ));
        }
        if let EntryKind::Note {
            condition: Some(condition),
            ..
        } = &draft.kind
        {
            crate::Condition::parse(condition)?;
        }
        self.authorize(db, principal, &draft.sources)
    }
}

pub(crate) fn load(db: &Connection, id: u64) -> Result<Entry> {
    let payload: Option<String> = db
        .query_row("SELECT payload FROM entries WHERE id=?1", [id], |row| {
            row.get(0)
        })
        .optional()?;
    Ok(serde_json::from_str(&payload.ok_or(Error::NotFound)?)?)
}

pub(crate) fn persist(tx: &Transaction<'_>, entry: &Entry) -> Result<()> {
    // 先使旧派生索引失效，再保存新修订；所有步骤仍在调用方同一事务中。
    // 外部模型正在使用旧正文时，CAS 会阻止其返回后把向量挂到新修订上。
    tx.execute("DELETE FROM vectors WHERE id=?1", [entry.id])?;
    tx.execute("DELETE FROM entry_fts WHERE rowid=?1", [entry.id])?;
    tx.execute("DELETE FROM entry_trigram WHERE rowid=?1", [entry.id])?;
    tx.execute(
        "UPDATE entries SET revision=?2,payload=?3 WHERE id=?1",
        params![entry.id, entry.revision, serde_json::to_string(entry)?],
    )?;
    tx.execute(
        "INSERT INTO revisions(id,revision,payload) VALUES(?1,?2,?3)",
        params![entry.id, entry.revision, serde_json::to_string(entry)?],
    )?;
    if searchable(&entry.state) {
        tx.execute(
            "INSERT INTO entry_fts(rowid,content) VALUES(?1,?2)",
            params![entry.id, entry.content],
        )?;
        tx.execute(
            "INSERT INTO entry_trigram(rowid,content) VALUES(?1,?2)",
            params![entry.id, entry.content],
        )?;
    }
    Ok(())
}

pub(crate) fn searchable(state: &EntryState) -> bool {
    matches!(
        state,
        EntryState::Active | EntryState::Pending | EntryState::Ready
    )
}

pub(crate) fn source_key(source: &SourceRef) -> Result<String> {
    Ok(serde_json::to_string(&(
        &source.project,
        &source.session,
        &source.message,
        &source.part,
        &source.call,
    ))?)
}
pub(crate) fn initial_state(kind: &EntryKind) -> EntryState {
    match kind {
        EntryKind::Note {
            condition: Some(_), ..
        } => EntryState::Pending,
        _ => EntryState::Active,
    }
}
fn validate_state(kind: &EntryKind, state: &EntryState) -> Result<()> {
    let valid = match kind {
        EntryKind::Note { condition, .. } => {
            matches!(state, EntryState::Dismissed)
                || (condition.is_some()
                    && matches!(state, EntryState::Pending | EntryState::Ready))
                || (condition.is_none() && matches!(state, EntryState::Active))
        }
        _ => matches!(
            state,
            EntryState::Active
                | EntryState::Archived
                | EntryState::Superseded(_)
        ),
    };
    if !valid {
        return Err(Error::Invalid("非法知识状态转换".into()));
    }
    Ok(())
}
