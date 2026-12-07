//! 共享的合并/删除事务实现；不拥有连接、不提交事务，也不跨await
use crate::{
    store::{persist, source_key},
    *,
};
use rusqlite::Transaction;

pub(crate) fn merge_in_transaction(
    store: &KnowledgeStore,
    tx: &Transaction<'_>,
    principal: &str,
    originals: &[(u64, u64)],
    mut draft: Draft,
) -> Result<Entry> {
    if originals.len() < 2 || !matches!(draft.kind, EntryKind::Memory(_)) {
        return Err(Error::Invalid("merge需要至少两个事实".into()));
    }
    let old = merge_candidates(store, tx, principal, originals)?;
    for entry in &old {
        for source in &entry.sources {
            if !draft.sources.contains(source) {
                draft.sources.push(source.clone());
            }
        }
    }
    store.validate_draft(tx, principal, &draft)?;
    let merged = insert_draft(tx, &draft)?;
    for mut entry in old {
        entry.state = EntryState::Superseded(merged.id);
        entry.revision += 1;
        persist(tx, &entry)?;
    }
    Ok(merged)
}
fn merge_candidates(
    store: &KnowledgeStore,
    tx: &Transaction<'_>,
    principal: &str,
    originals: &[(u64, u64)],
) -> Result<Vec<Entry>> {
    let mut old = Vec::new();
    for (id, revision) in originals {
        if old.iter().any(|entry: &Entry| entry.id == *id) {
            return Err(Error::Invalid("重复merge身份".into()));
        }
        let entry = store.checked(tx, principal, *id, *revision)?;
        if !matches!(entry.kind, EntryKind::Memory(_)) {
            return Err(Error::Invalid("只能merge事实".into()));
        }
        old.push(entry);
    }
    Ok(old)
}
pub(crate) fn insert_draft(
    tx: &Transaction<'_>,
    draft: &Draft,
) -> Result<Entry> {
    tx.execute("INSERT INTO entries(revision,payload) VALUES(1,'')", [])?;
    let recorded_at_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|duration| u64::try_from(duration.as_millis()).ok());
    let entry = Entry {
        recorded_at_ms,
        id: tx.last_insert_rowid() as u64,
        revision: 1,
        kind: draft.kind.clone(),
        content: draft.content.clone(),
        sources: draft.sources.clone(),
        state: crate::store::initial_state(&draft.kind),
        verification: Verification::Unverified,
    };
    persist(tx, &entry)?;
    Ok(entry)
}

pub(crate) fn delete_dependents(tx: &Transaction<'_>, key: &str) -> Result<()> {
    let mut statement =
        tx.prepare("SELECT id,payload FROM revisions ORDER BY id,revision")?;
    let rows = statement.query_map([], |row| {
        Ok((row.get::<_, u64>(0)?, row.get::<_, String>(1)?))
    })?;
    let mut ids = std::collections::BTreeSet::new();
    for row in rows {
        let (id, payload) = row?;
        let entry: Entry = serde_json::from_str(&payload)?;
        if contains_source(&entry.sources, key)? {
            ids.insert(id);
        }
    }
    drop(statement);
    for id in ids {
        tx.execute("DELETE FROM entry_fts WHERE rowid=?1", [id])?;
        tx.execute("DELETE FROM entry_trigram WHERE rowid=?1", [id])?;
        tx.execute("DELETE FROM entries WHERE id=?1", [id])?;
    }
    delete_publications(tx, key)
}
fn delete_publications(tx: &Transaction<'_>, key: &str) -> Result<()> {
    let mut statement = tx.prepare("SELECT rowid,payload FROM publications")?;
    let rows = statement.query_map([], |row| {
        Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
    })?;
    let mut ids = Vec::new();
    for row in rows {
        let (id, payload) = row?;
        let publication: Publication = serde_json::from_str(&payload)?;
        if contains_source(&publication.sources, key)? {
            ids.push(id);
        }
    }
    drop(statement);
    for id in ids {
        tx.execute("DELETE FROM publications WHERE rowid=?1", [id])?;
    }
    Ok(())
}
fn contains_source(sources: &[SourceRef], key: &str) -> Result<bool> {
    for source in sources {
        if source_key(source)? == key {
            return Ok(true);
        }
    }
    Ok(false)
}
