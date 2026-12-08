//! 本地词法、可选向量与重排融合；索引只给候选，输出权威仍为来源授权
//!
//! 同步路径适用于小规模离线查询；生产异步向量评分见 vector_async
use crate::{
    store::{load, searchable},
    *,
};
use composition_compat::ComponentValue;
use rusqlite::params;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// 向量模型及绑定代次；仅完全相同身份的派生索引可以复用
#[derive(
    Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ComponentValue,
)]
#[component_value(name = "knowledge.vector_identity", version = 1)]
pub struct VectorIdentity {
    /// 模型身份，不是访问凭据
    pub model: String,
    /// 必须等于每条向量的长度
    pub dimensions: u32,
    /// 模型或绑定切换后的代次
    pub generation: u64,
}
/// 受限查询；已可见 ID 由宿主按实际投影冻结，不是模型的授权列表
#[derive(Clone, Debug, ComponentValue)]
#[component_value(name = "knowledge.query", version = 3)]
pub struct SearchQuery {
    /// 已授权排序结果的分页偏移，最大10000；不改变候选授权规则。
    pub offset: u32,
    /// 最多 4096 字节的查询文本，可直接使用 #ID
    pub text: String,
    /// 返回条数，必须为 1..=100
    pub limit: u32,
    /// 本轮视图中已可见的知识 ID，检索时排除
    pub visible: Vec<u64>,
    /// 截断候选前生效的类型和意图作用域筛选
    pub selection: SearchSelection,
}
/// 候选约束在任何名额截断或远端调用前应用；None保留完整本地检索。
#[derive(Clone, Debug, Default, ComponentValue)]
#[component_value(name = "knowledge.search_selection", version = 2)]
pub struct SearchSelection {
    /// 首次发布UTC毫秒下界，包含端点；有日期限制时未知日期不匹配。
    pub from_ms: Option<u64>,
    /// 首次发布UTC毫秒上界，包含端点。
    pub to_ms: Option<u64>,
    /// None 不限制类型，Some 空列表不接受任何类型
    pub kinds: Option<Vec<SearchKind>>,
    /// 只限制 note 的会话范围，不授予原文权限
    pub note_scope: Option<String>,
}
/// 检索来源类型；与 Memory 的用途分类无关
#[derive(Clone, Debug, PartialEq, Eq, ComponentValue)]
#[component_value(name = "knowledge.search_kind", version = 1)]
pub enum SearchKind {
    /// 持久事实
    Memory,
    /// 待办意图
    Note,
    /// 可复用问答
    Primer,
}
impl SearchSelection {
    /// 仅检查 entry 的类型和 note 范围，不校验状态、权限或墓碑
    pub fn permits(&self, entry: &Entry) -> bool {
        if (self.from_ms.is_some() || self.to_ms.is_some())
            && !entry.recorded_at_ms.is_some_and(|time| {
                self.from_ms.is_none_or(|from| time >= from)
                    && self.to_ms.is_none_or(|to| time <= to)
            })
        {
            return false;
        }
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
/// 实时授权后的知识版本及融合分数
#[derive(Clone, Debug, ComponentValue)]
#[component_value(name = "knowledge.hit", version = 1)]
pub struct SearchHit {
    /// 查询返回时再次复核过的完整条目
    pub entry: Entry,
    /// 用于排序的融合分数，不是验证置信度
    pub score: f64,
}

/// 注入即显式启用。默认None，绝无隐式模型下载或网络请求
pub trait Embedding {
    /// 返回索引复用身份；模型或绑定切换须改变身份
    fn identity(&self) -> VectorIdentity;
    /// 对 text 生成有限非零向量；失败保留业务错误
    ///
    /// 同步调用可能进入外部实现，调用方不得持有 SQLite 借用
    fn embed(&self, text: &str) -> Result<Vec<f32>>;
}
/// 只接收已授权的候选；返回ID顺序，宿主随后再次授权
pub trait Reranker {
    /// 按 query 返回候选 ID 优先顺序；未知 ID 不会授予新候选或权限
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
                offset: 0,
                text: String::new(),
                limit: 100,
                visible: vec![],
                selection: SearchSelection::default(),
            },
        )
    }
    /// 返回最多 100 个未建立 identity 索引且实时可读的条目
    ///
    /// query 的 selection/visible 和 note_scope 在名额截断前生效
    /// 只选择候选，不调用模型、不占用远端费用预算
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
    pub fn has_vector(
        &self,
        id: u64,
        revision: u64,
        identity: &VectorIdentity,
    ) -> Result<bool> {
        Ok(self.db.borrow().query_row(
            "SELECT EXISTS(SELECT 1 FROM vectors WHERE id=?1 AND revision=?2 \
             AND model=?3 AND dims=?4 AND generation=?5)",
            params![
                id,
                revision,
                identity.model,
                identity.dimensions,
                identity.generation
            ],
            |row| row.get(0),
        )?)
    }
    /// 将 vector 绑定到 id 的 expected 修订和精确 identity
    ///
    /// 非有限/零/错维向量为 Invalid，过期或非可检索条目为 Conflict
    /// 事务内复核实时授权；旧身份不能覆盖后被误作新模型索引使用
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
        let tx = db.transaction_with_behavior(
            rusqlite::TransactionBehavior::Immediate,
        )?;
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

    /// 查询本地候选，可显式启用 embedding 和 reranker，返回最多 limit 条
    ///
    /// 参数超界为 Invalid，外部能力错误直接传播；外部调用后重读并授权
    /// 已变更、被删除和撤权条目不会输出，整个过程不修改知识正文
    pub fn search(
        &self,
        principal: &str,
        query: SearchQuery,
        embedding: Option<&dyn Embedding>,
        reranker: Option<&dyn Reranker>,
    ) -> Result<Vec<SearchHit>> {
        if query.limit == 0
            || query.limit > 100
            || query.offset > 10000
            || query.text.len() > 4096
        {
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
            100usize.max(query.offset as usize + query.limit as usize)
        } else {
            query.offset as usize + query.limit as usize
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
            let candidates: Vec<_> =
                hits.iter().map(|hit| hit.entry.clone()).collect();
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
        Ok(hits
            .into_iter()
            .skip(query.offset as usize)
            .take(query.limit as usize)
            .collect())
    }

    pub(crate) fn lexical_scores(
        &self,
        query: &SearchQuery,
    ) -> Result<BTreeMap<u64, f64>> {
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
            if search.visible.contains(&id)
                || !search.selection.permits(&load(&db, id)?)
            {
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
            || ((query.selection.kinds.is_some()
                || query.selection.note_scope.is_some()
                || query.selection.from_ms.is_some()
                || query.selection.to_ms.is_some())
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

pub(crate) fn validate_vector(
    identity: &VectorIdentity,
    vector: &[f32],
) -> Result<()> {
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
    let norm =
        |v: &[f32]| v.iter().map(|x| f64::from(*x).powi(2)).sum::<f64>().sqrt();
    dot / (norm(a) * norm(b))
}
