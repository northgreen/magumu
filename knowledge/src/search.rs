use crate::{
    store::{load, searchable},
    *,
};
use composition_compat::ComponentValue;
use rusqlite::params;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ComponentValue)]
#[component_value(name = "knowledge.vector_identity", version = 1)]
pub struct VectorIdentity {
    pub model: String,
    pub dimensions: u32,
    pub generation: u64,
}
#[derive(Clone, Debug, ComponentValue)]
#[component_value(name = "knowledge.query", version = 2)]
pub struct SearchQuery {
    pub text: String,
    pub limit: u32,
    pub visible: Vec<u64>,
    pub selection: SearchSelection,
}
/// 候选约束在任何名额截断或远端调用前应用；None保留完整本地检索。
#[derive(Clone, Debug, Default, ComponentValue)]
#[component_value(name = "knowledge.search_selection", version = 1)]
pub struct SearchSelection {
    pub kinds: Option<Vec<SearchKind>>,
    pub note_scope: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Eq, ComponentValue)]
#[component_value(name = "knowledge.search_kind", version = 1)]
pub enum SearchKind {
    Memory,
    Note,
    Primer,
}
impl SearchSelection {
    pub fn permits(&self, entry: &Entry) -> bool {
        let kind = match &entry.kind {
            EntryKind::Memory(_) => SearchKind::Memory,
            EntryKind::Note { session, .. } => {
                if self
                    .note_scope
                    .as_ref()
                    .is_some_and(|scope| session.as_ref() != Some(scope))
                {
                    return false;
                }
                SearchKind::Note
            }
            EntryKind::Primer { .. } => SearchKind::Primer,
        };
        self.kinds
            .as_ref()
            .is_none_or(|kinds| kinds.contains(&kind))
    }
}
#[derive(Clone, Debug, ComponentValue)]
#[component_value(name = "knowledge.hit", version = 1)]
pub struct SearchHit {
    pub entry: Entry,
    pub score: f64,
}

/// 注入即显式启用。默认None，绝无隐式模型下载或网络请求
pub trait Embedding {
    fn identity(&self) -> VectorIdentity;
    fn embed(&self, text: &str) -> Result<Vec<f32>>;
}
/// 只接收已授权的候选；返回ID顺序，宿主随后再次授权
pub trait Reranker {
    fn rank(&self, query: &str, candidates: &[Entry]) -> Result<Vec<u64>>;
}

impl KnowledgeStore {
    /// 每批最多100个尚未建立本模型索引的条目；不把全项目正文驻留内存。
    pub fn vector_candidates(
        &self,
        principal: &str,
        identity: &VectorIdentity,
        note_scope: Option<&str>,
    ) -> Result<Vec<Entry>> {
        self.vector_candidates_selected(
            principal,
            identity,
            note_scope,
            &SearchQuery {
                text: String::new(),
                limit: 100,
                visible: vec![],
                selection: SearchSelection::default(),
            },
        )
    }
    pub fn vector_candidates_selected(
        &self,
        principal: &str,
        identity: &VectorIdentity,
        note_scope: Option<&str>,
        query: &SearchQuery,
    ) -> Result<Vec<Entry>> {
        let db = self.db.borrow();
        let mut statement = db.prepare(
            "SELECT e.payload FROM entries e \
             LEFT JOIN vectors v ON v.id=e.id AND v.revision=e.revision \
             AND v.model=?1 AND v.dims=?2 AND v.generation=?3 \
             WHERE v.id IS NULL ORDER BY e.id",
        )?;
        let rows = statement.query_map(
            params![identity.model, identity.dimensions, identity.generation],
            |row| row.get::<_, String>(0),
        )?;
        let mut entries = Vec::new();
        for payload in rows {
            let entry: Entry = serde_json::from_str(&payload?)?;
            if !searchable(&entry.state)
                || !query.selection.permits(&entry)
                || query.visible.contains(&entry.id)
                || matches!(&entry.kind, EntryKind::Note {session, ..} if session.as_deref() != note_scope)
                || self.authorize(&db, principal, &entry.sources).is_err()
            {
                continue;
            }
            entries.push(entry);
            if entries.len() == 100 {
                break;
            }
        }
        Ok(entries)
    }
    /// 仅检查派生索引身份；调用者仍必须在读取正文及发布前实时授权。
    pub fn has_vector(&self, id: u64, revision: u64, identity: &VectorIdentity) -> Result<bool> {
        Ok(self.db.borrow().query_row(
            "SELECT EXISTS(SELECT 1 FROM vectors WHERE id=?1 AND revision=?2 AND model=?3 AND dims=?4 AND generation=?5)",
            params![id, revision, identity.model, identity.dimensions, identity.generation],
            |row| row.get(0),
        )?)
    }
    pub fn index_vector(
        &self,
        principal: &str,
        id: u64,
        expected: u64,
        identity: &VectorIdentity,
        vector: &[f32],
    ) -> Result<()> {
        validate_vector(identity, vector)?;
        let mut db = self.db.borrow_mut();
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let entry = self.checked(&tx, principal, id, expected)?;
        if !searchable(&entry.state) {
            return Err(Error::Conflict);
        }
        tx.execute(
            "INSERT OR REPLACE INTO vectors VALUES(?1,?2,?3,?4,?5,?6)",
            params![
                id,
                expected,
                identity.model,
                identity.dimensions,
                identity.generation,
                serde_json::to_string(vector)?
            ],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn search(
        &self,
        principal: &str,
        query: SearchQuery,
        embedding: Option<&dyn Embedding>,
        reranker: Option<&dyn Reranker>,
    ) -> Result<Vec<SearchHit>> {
        if query.limit == 0 || query.limit > 100 || query.text.len() > 4096 {
            return Err(Error::Invalid(
                "搜索limit需1..100，query不超过4096字节".into(),
            ));
        }
        let mut scores = self.lexical_scores(&query)?;
        if let Some(embedding) = embedding {
            self.semantic_scores(&query, embedding, &mut scores)?;
        }
        let visible: BTreeSet<_> = query.visible.iter().copied().collect();
        let candidate_limit = if reranker.is_some() {
            100
        } else {
            query.limit as usize
        };
        let mut hits = self.authorized_hits(
            principal,
            scores,
            &visible,
            &query.selection,
            candidate_limit,
        )?;
        hits.sort_by(|a, b| {
            b.score
                .total_cmp(&a.score)
                .then(a.entry.id.cmp(&b.entry.id))
        });
        if let Some(reranker) = reranker {
            let candidates: Vec<_> = hits.iter().map(|hit| hit.entry.clone()).collect();
            let order = reranker.rank(&query.text, &candidates)?;
            hits.sort_by_key(|hit| {
                order
                    .iter()
                    .position(|id| *id == hit.entry.id)
                    .unwrap_or(usize::MAX)
            });
        }
        // embedding/rerank可能进入外部代码，返回前不能复用先前授权快照
        hits.retain(|hit| {
            self.get(principal, hit.entry.id)
                .is_ok_and(|entry| entry == hit.entry)
        });
        hits.truncate(query.limit as usize);
        Ok(hits)
    }

    pub(crate) fn lexical_scores(&self, query: &SearchQuery) -> Result<BTreeMap<u64, f64>> {
        let text = &query.text;
        let db = self.db.borrow();
        let mut scores = BTreeMap::new();
        if let Ok(id) = text.trim().trim_start_matches('#').parse::<u64>() {
            scores.insert(id, 1.0);
        }
        let expression = text
            .split_whitespace()
            .map(|term| format!("\"{}\"", term.replace('"', "\"\"")))
            .collect::<Vec<_>>()
            .join(" OR ");
        if expression.is_empty() {
            return Ok(scores);
        }
        lexical_lane(
            &db,
            query,
            &expression,
            "SELECT rowid FROM entry_fts WHERE entry_fts MATCH ?1 ORDER BY bm25(entry_fts)",
            &mut scores,
        )?;
        // unicode61按词检索；trigram补足中文连续正文中的子串
        let literal = format!("\"{}\"", text.replace('"', "\"\""));
        lexical_lane(
            &db,
            query,
            &literal,
            "SELECT rowid FROM entry_trigram WHERE entry_trigram MATCH ?1 ORDER BY bm25(entry_trigram)",
            &mut scores,
        )?;
        if text.chars().count() <= 2 {
            lexical_lane(
                &db,
                query,
                text,
                "SELECT rowid FROM entry_fts WHERE instr(content,?1)>0",
                &mut scores,
            )?;
        }
        Ok(scores)
    }

    fn semantic_scores(
        &self,
        search: &SearchQuery,
        embedding: &dyn Embedding,
        scores: &mut BTreeMap<u64, f64>,
    ) -> Result<()> {
        let identity = embedding.identity();
        let query = embedding.embed(&search.text)?;
        validate_vector(&identity, &query)?;
        let db = self.db.borrow();
        let mut statement = db.prepare(
            "SELECT v.id,v.embedding FROM vectors v JOIN entries e ON e.id=v.id
             WHERE v.revision=e.revision AND model=?1 AND dims=?2 AND generation=?3",
        )?;
        let rows = statement.query_map(
            params![identity.model, identity.dimensions, identity.generation],
            |row| Ok((row.get::<_, u64>(0)?, row.get::<_, String>(1)?)),
        )?;
        let mut matches = Vec::new();
        for row in rows {
            let (id, payload) = row?;
            if search.visible.contains(&id) || !search.selection.permits(&load(&db, id)?) {
                continue;
            }
            let vector: Vec<f32> = serde_json::from_str(&payload)?;
            validate_vector(&identity, &vector)?;
            matches.push((id, cosine(&query, &vector)));
        }
        matches.sort_by(|a, b| b.1.total_cmp(&a.1));
        for (rank, (id, _)) in matches.into_iter().take(500).enumerate() {
            *scores.entry(id).or_default() += 1.0 / (60.0 + rank as f64);
        }
        Ok(())
    }

    pub(crate) fn authorized_hits(
        &self,
        principal: &str,
        scores: BTreeMap<u64, f64>,
        visible: &BTreeSet<u64>,
        selection: &SearchSelection,
        limit: usize,
    ) -> Result<Vec<SearchHit>> {
        let db = self.db.borrow();
        let mut hits = Vec::new();
        // 先按融合分数排列ID，再逐个授权，只加载实际需要的正文。
        // 未授权候选不占名额；排序器最多100条，不把所有命中常驻内存。
        let mut ordered: Vec<_> = scores.into_iter().collect();
        ordered.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        for (id, score) in ordered {
            if visible.contains(&id) {
                continue;
            }
            let entry = match load(&db, id) {
                Ok(entry) => entry,
                Err(Error::NotFound) => continue,
                Err(error) => return Err(error),
            };
            if !searchable(&entry.state)
                || !selection.permits(&entry)
                || self.authorize(&db, principal, &entry.sources).is_err()
            {
                continue;
            }
            hits.push(SearchHit { entry, score });
            if hits.len() >= limit {
                break;
            }
        }
        Ok(hits)
    }
}

fn lexical_lane(
    db: &rusqlite::Connection,
    query: &SearchQuery,
    text: &str,
    sql: &str,
    scores: &mut BTreeMap<u64, f64>,
) -> Result<()> {
    let mut statement = db.prepare(sql)?;
    let rows = statement.query_map([text], |row| row.get::<_, u64>(0))?;
    let mut rank = 0;
    for id in rows {
        let id = id?;
        if query.visible.contains(&id)
            || ((query.selection.kinds.is_some() || query.selection.note_scope.is_some())
                && !query.selection.permits(&load(db, id)?))
        {
            continue;
        }
        *scores.entry(id).or_default() += 1.0 / (60.0 + f64::from(rank));
        rank += 1;
        if rank == 500 {
            break;
        }
    }
    Ok(())
}

pub(crate) fn validate_vector(identity: &VectorIdentity, vector: &[f32]) -> Result<()> {
    if identity.model.is_empty()
        || identity.dimensions == 0
        || identity.dimensions > 65_536
        || vector.len() != identity.dimensions as usize
        || vector.iter().any(|value| !value.is_finite())
        || vector.iter().all(|value| *value == 0.0)
    {
        return Err(Error::Invalid("向量身份/维度/有限非零向量无效".into()));
    }
    Ok(())
}
pub(crate) fn cosine(a: &[f32], b: &[f32]) -> f64 {
    let dot: f64 = a
        .iter()
        .zip(b)
        .map(|(x, y)| f64::from(*x) * f64::from(*y))
        .sum();
    let norm = |v: &[f32]| v.iter().map(|x| f64::from(*x).powi(2)).sum::<f64>().sqrt();
    dot / (norm(a) * norm(b))
}
