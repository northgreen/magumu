use crate::*;
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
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
        let mut query = db.prepare("SELECT payload FROM entries ORDER BY id")?;
        let rows = query.query_map([], |row| row.get::<_, String>(0))?;
        let mut sources = Vec::new();
        for row in rows {
            let entry: Entry = serde_json::from_str(&row?)?;
            if matches!(entry.kind, EntryKind::Memory(_) | EntryKind::Primer { .. })
                && searchable(&entry.state)
            {
                sources.extend(entry.sources);
            }
        }
        let mut index = 0;
        while index < sources.len() {
            for source in crate::originals::dependencies(&db, &sources[index])? {
                if !sources.contains(&source) {
                    sources.push(source);
                }
            }
            index += 1;
        }
        Ok(sources)
    }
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

    pub fn write(&self, principal: &str, draft: Draft) -> Result<Entry> {
        let mut db = self.db.borrow_mut();
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        self.validate_draft(&tx, principal, &draft)?;
        let entry = crate::mutations::insert_draft(&tx, &draft)?;
        tx.commit()?;
        Ok(entry)
    }

    pub fn get(&self, principal: &str, id: u64) -> Result<Entry> {
        let db = self.db.borrow();
        let entry = load(&db, id)?;
        self.authorize(&db, principal, &entry.sources)?;
        Ok(entry)
    }

    pub fn list(&self, principal: &str) -> Result<Vec<Entry>> {
        let db = self.db.borrow();
        let mut statement = db.prepare("SELECT payload FROM entries ORDER BY id")?;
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

    pub fn update(&self, principal: &str, id: u64, expected: u64, draft: Draft) -> Result<Entry> {
        let mut db = self.db.borrow_mut();
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut entry = self.checked(&tx, principal, id, expected)?;
        self.validate_draft(&tx, principal, &draft)?;
        if std::mem::discriminant(&entry.kind) != std::mem::discriminant(&draft.kind) {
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

    pub fn transition(
        &self,
        principal: &str,
        id: u64,
        expected: u64,
        state: EntryState,
    ) -> Result<Entry> {
        let mut db = self.db.borrow_mut();
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut entry = self.checked(&tx, principal, id, expected)?;
        validate_state(&entry.kind, &state)?;
        if matches!(state, EntryState::Superseded(_)) {
            return Err(Error::Invalid("supersede仅通过merge发布".into()));
        }
        entry.state = state;
        entry.revision += 1;
        persist(&tx, &entry)?;
        tx.commit()?;
        Ok(entry)
    }

    /// 合并和旧事实supersede处于同一写事务；任一revision过期全体不变
    pub fn merge(
        &self,
        principal: &str,
        originals: Vec<(u64, u64)>,
        draft: Draft,
    ) -> Result<Entry> {
        let mut db = self.db.borrow_mut();
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let merged =
            crate::mutations::merge_in_transaction(self, &tx, principal, &originals, draft)?;
        tx.commit()?;
        Ok(merged)
    }

    /// 删除来源同时撤除所有依赖知识；墓碑按稳定身份覆盖未来的revision
    pub fn delete_source(&self, principal: &str, source: &SourceRef) -> Result<()> {
        if source.project != self.project || !self.authority.permits(principal, source) {
            return Err(Error::Denied);
        }
        let mut db = self.db.borrow_mut();
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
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
    pub fn revisions(&self, principal: &str, id: u64) -> Result<Vec<Entry>> {
        self.get(principal, id)?;
        let db = self.db.borrow();
        let mut statement =
            db.prepare("SELECT payload FROM revisions WHERE id=?1 ORDER BY revision")?;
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
            if source.project != self.project || !self.authority.permits(principal, source) {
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
            return Err(Error::Invalid("正文需为1..262144字节并提供证据来源".into()));
        }
        if let EntryKind::Note {
            condition: Some(condition),
            ..
        } = &draft.kind
            && condition.trim().is_empty()
        {
            return Err(Error::Invalid("空外部条件".into()));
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
                || (condition.is_some() && matches!(state, EntryState::Pending | EntryState::Ready))
                || (condition.is_none() && matches!(state, EntryState::Active))
        }
        _ => matches!(
            state,
            EntryState::Active | EntryState::Archived | EntryState::Superseded(_)
        ),
    };
    if !valid {
        return Err(Error::Invalid("非法知识状态转换".into()));
    }
    Ok(())
}
