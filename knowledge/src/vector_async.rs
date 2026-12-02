//! 生产向量扫描以有界页复制到计算线程；LocalSet只做短SQLite读取和最终授权。
use crate::search::{cosine, validate_vector};
use crate::*;
use rusqlite::params;
use std::collections::{BTreeMap, BTreeSet};
use tokio_util::sync::CancellationToken;

impl KnowledgeStore {
    /// 融合 query 的词法分数和指定 identity/vector 的已存向量相似度
    ///
    /// 每页最多 64 行/2MiB；复制编码后在线程评分，SQLite 借用不跨 await
    /// cancel 中止扫描并返回 Cancelled；已投递的有界纯计算页不持数据库句柄
    /// 向量/查询非法为 Invalid，最终按当前修订与来源权限过滤结果
    pub async fn search_vector_async(
        &self,
        principal: &str,
        query: SearchQuery,
        identity: VectorIdentity,
        vector: Vec<f32>,
        cancel: CancellationToken,
    ) -> Result<Vec<SearchHit>> {
        if query.limit == 0
            || query.limit > 100
            || query.offset > 10000
            || query.text.len() > 4096
        {
            return Err(Error::Invalid("搜索limit/query边界".into()));
        }
        validate_vector(&identity, &vector)?;
        let mut best: Vec<(u64, u64, f64)> = Vec::new();
        let mut after = 0;
        loop {
            if cancel.is_cancelled() {
                return Err(Error::Cancelled);
            }
            let mut page = self.vector_page(&identity, after)?;
            if page.is_empty() {
                break;
            }
            after = page.last().unwrap().0;
            // 不允许排除来源占据向量前500名，亦不为它计算相似度。
            page.retain(|(id, revision, _)| {
                !query.visible.contains(id)
                    && self.get(principal, *id).is_ok_and(|entry| {
                        entry.revision == *revision
                            && query.selection.permits(&entry)
                    })
            });
            let identity = identity.clone();
            let vector = vector.clone();
            // 页只持有编码副本；计算线程不取得 Rc/连接或授权能力。
            // 取消可丢弃等待，线程上的有界纯计算不再具备发布权限。
            let scoring = tokio::task::spawn_blocking(move || {
                score_page(page, identity, vector)
            });
            let scored = tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(Error::Cancelled),
                scored = scoring => scored.map_err(|_| Error::Invalid("向量计算线程终止".into()))??,
            };
            best.extend(scored);
            best.sort_by(|a, b| b.2.total_cmp(&a.2).then(a.0.cmp(&b.0)));
            best.truncate(500);
            tokio::task::yield_now().await;
        }
        let mut scores = self.lexical_scores(&query)?;
        let revisions: BTreeMap<_, _> = best
            .iter()
            .map(|(id, revision, _)| (*id, *revision))
            .collect();
        for (rank, (id, revision, _)) in best.into_iter().enumerate() {
            if self
                .get(principal, id)
                .is_ok_and(|entry| entry.revision == revision)
            {
                *scores.entry(id).or_default() += 1.0 / (60.0 + rank as f64);
            }
        }
        let visible: BTreeSet<_> = query.visible.into_iter().collect();
        let mut hits = self.authorized_hits(
            principal,
            scores,
            &visible,
            &query.selection,
            query.offset as usize + query.limit as usize,
        )?;
        // SQLite页之间可发生更新/撤权；旧向量不能把新正文误当成原版本。
        hits.retain(|hit| {
            revisions
                .get(&hit.entry.id)
                .is_none_or(|revision| *revision == hit.entry.revision)
        });
        Ok(hits
            .into_iter()
            .skip(query.offset as usize)
            .take(query.limit as usize)
            .collect())
    }
    fn vector_page(
        &self,
        identity: &VectorIdentity,
        after: u64,
    ) -> Result<Vec<VectorRow>> {
        let db = self.db.borrow();
        let mut statement = db.prepare(
            "SELECT v.id,v.revision,v.embedding FROM vectors v \
             JOIN entries e ON e.id=v.id \
             WHERE v.revision=e.revision AND v.model=?1 AND v.dims=?2 \
             AND v.generation=?3 AND v.id>?4 ORDER BY v.id LIMIT 64",
        )?;
        let rows = statement.query_map(
            params![
                identity.model,
                identity.dimensions,
                identity.generation,
                after
            ],
            |row| Ok((row.get(0)?, row.get(1)?, row.get::<_, String>(2)?)),
        )?;
        let mut bytes = 0usize;
        let mut page = Vec::new();
        for row in rows {
            let row = row?;
            if row.2.len() > 2 * 1024 * 1024 {
                return Err(Error::Invalid("单向量编码超过2MiB".into()));
            }
            if bytes.saturating_add(row.2.len()) > 2 * 1024 * 1024 {
                break;
            }
            bytes += row.2.len();
            page.push(row);
        }
        Ok(page)
    }
}
type VectorRow = (u64, u64, String);
fn score_page(
    page: Vec<VectorRow>,
    identity: VectorIdentity,
    query: Vec<f32>,
) -> Result<Vec<(u64, u64, f64)>> {
    page.into_iter()
        .map(|(id, revision, payload)| {
            let vector: Vec<f32> = serde_json::from_str(&payload)?;
            validate_vector(&identity, &vector)?;
            Ok((id, revision, cosine(&query, &vector)))
        })
        .collect()
}
