//! Journal确认后的可恢复索引副本。身份墓碑优先于重新摄取。
use crate::*;
use rusqlite::{OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};

/// 原文档案来源类别，用于候选截断前筛选
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, composition_compat::ComponentValue,
)]
#[component_value(name = "knowledge.archive_kind", version = 1)]
pub enum ArchiveKind {
    /// 已确认的会话消息
    Message,
    /// 宿主显式摄取的 Git 提交档案
    GitCommit,
}

/// 原文索引副本；元数据查询返回空 payload，不代表原文为空
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Original {
    /// 派生原文所依赖的来源，读取和删除均沿依赖检查
    #[serde(default)]
    pub dependencies: Vec<SourceRef>,
    /// 仅供 FTS 的可搜索文本，不作为恢复正文
    #[serde(default)]
    pub search_text: String,
    /// 不可变原文的完整身份和内容锚点
    pub source: SourceRef,
    /// 由原文组件解释的序列化正文
    pub payload: String,
    /// 原始所有者身份，不是当前事实共享主体
    pub owner: String,
    /// 可选任务身份，供宿主建立当前授权索引
    pub task: Option<String>,
}
impl KnowledgeStore {
    /// 增量同步不可变来源授权元数据，不驻留历史正文。
    pub fn original_metadata_since(
        &self,
        cursor: u64,
    ) -> Result<(u64, Vec<Original>)> {
        let db = self.db.borrow();
        let mut query = db.prepare(
            "SELECT sequence,reference,owner,task FROM original_events \
             WHERE sequence>?1 ORDER BY sequence",
        )?;
        let rows = query.query_map([cursor], |row| {
            Ok((
                row.get::<_, u64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, Option<String>>(3)?,
            ))
        })?;
        let mut next = cursor;
        let mut originals = Vec::new();
        for row in rows {
            let (sequence, reference, owner, task) = row?;
            next = sequence;
            originals.push(Original {
                source: serde_json::from_str(&reference)?,
                owner,
                task,
                payload: String::new(),
                search_text: String::new(),
                dependencies: vec![],
            });
        }
        Ok((next, originals))
    }
    /// 宿主启动只加载授权元数据，不把历史正文整体驻留内存。
    pub fn original_metadata(&self) -> Result<Vec<Original>> {
        let db = self.db.borrow();
        let mut query = db.prepare(
            "SELECT reference,owner,task FROM originals ORDER BY source",
        )?;
        let rows = query.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<String>>(2)?,
            ))
        })?;
        rows.map(|row| {
            let (reference, owner, task) = row?;
            Ok(Original {
                source: serde_json::from_str(&reference)?,
                owner,
                task,
                payload: String::new(),
                search_text: String::new(),
                dependencies: vec![],
            })
        })
        .collect()
    }
    /// 仅供可信持久化宿主调用；相同身份不能被另一份正文覆盖。
    pub fn index_original(&self, original: &Original) -> Result<()> {
        if original.source.project != self.project {
            return Err(Error::Denied);
        }
        let key = crate::store::source_key(&original.source)?;
        let mut db = self.db.borrow_mut();
        let tx =
            db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let deleted: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM tombstones WHERE source=?1)",
            [&key],
            |row| row.get(0),
        )?;
        if deleted {
            return Err(Error::DeletedSource);
        }
        let existing: Option<(String, String)> = tx
            .query_row(
                "SELECT reference,payload FROM originals WHERE source=?1",
                [&key],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let reference = serde_json::to_string(&original.source)?;
        for dependency in &original.dependencies {
            if dependency.project != self.project {
                return Err(Error::Denied);
            }
            let dependency_key = crate::store::source_key(dependency)?;
            let deleted: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM tombstones WHERE source=?1)",
                [&dependency_key],
                |row| row.get(0),
            )?;
            if deleted {
                // 拒绝派生副本也留下身份墓碑，后续去掉依赖不能复活。
                tx.execute(
                    "INSERT OR IGNORE INTO tombstones VALUES(?1)",
                    [&key],
                )?;
                tx.execute("DELETE FROM originals WHERE source=?1", [&key])?;
                tx.execute("DELETE FROM original_fts WHERE source=?1", [&key])?;
                crate::mutations::delete_dependents(&tx, &key)?;
                tx.commit()?;
                return Err(Error::DeletedSource);
            }
            tx.execute(
                "INSERT OR IGNORE INTO original_dependencies VALUES(?1,?2,?3)",
                params![
                    key,
                    dependency_key,
                    serde_json::to_string(dependency)?
                ],
            )?;
        }
        if let Some((old_reference, payload)) = existing {
            if old_reference != reference || payload != original.payload {
                return Err(Error::Conflict);
            }
            return Ok(());
        }
        tx.execute(
            "INSERT INTO originals VALUES(?1,?2,?3,?4,?5)",
            params![
                key,
                reference,
                original.payload,
                original.owner,
                original.task
            ],
        )?;
        tx.execute(
            "INSERT INTO original_fts(source,content) VALUES(?1,?2)",
            params![key, original.search_text],
        )?;
        tx.execute(
            "INSERT INTO original_events(source,reference,owner,task) VALUES(?1,?2,?3,?4)",
            params![key, reference, original.owner, original.task],
        )?;
        tx.commit()?;
        Ok(())
    }
    /// 元数据只给宿主建立实时授权索引，不能作为模型可调用服务导出。
    pub fn original_inventory(&self) -> Result<Vec<Original>> {
        let db = self.db.borrow();
        let mut query =
            db.prepare("SELECT reference,payload,owner,task FROM originals ORDER BY source")?;
        let rows = query.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, Option<String>>(3)?,
            ))
        })?;
        rows.map(|row| {
            let (reference, payload, owner, task) = row?;
            let source = serde_json::from_str(&reference)?;
            Ok(Original {
                dependencies: dependencies(&db, &source)?,
                source,
                payload,
                owner,
                task,
                search_text: String::new(),
            })
        })
        .collect()
    }
    /// 读取精确来源的正文，并核对主体对该来源及其依赖的实时授权。
    /// 缺失、身份冲突和删除分别返回 NotFound、Conflict 和 DeletedSource。
    pub fn original(
        &self,
        principal: &str,
        source: &SourceRef,
    ) -> Result<Original> {
        self.read_original(principal, source, true)
    }

    /// Verify the exact source and its dependencies without loading its body.
    pub fn check_original(
        &self,
        principal: &str,
        source: &SourceRef,
    ) -> Result<()> {
        self.read_original(principal, source, false).map(drop)
    }

    fn read_original(
        &self,
        principal: &str,
        source: &SourceRef,
        include_body: bool,
    ) -> Result<Original> {
        let db = self.db.borrow();
        self.authorize(&db, principal, std::slice::from_ref(source))?;
        let row = db
            .query_row(
                "SELECT reference,CASE WHEN ?2 THEN payload ELSE '' END,
                 owner,task FROM originals WHERE source=?1",
                params![crate::store::source_key(source)?, include_body],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                    ))
                },
            )
            .optional()?
            .ok_or(Error::NotFound)?;
        let original = Original {
            dependencies: dependencies(&db, source)?,
            search_text: String::new(),
            source: serde_json::from_str(&row.0)?,
            payload: row.1,
            owner: row.2,
            task: row.3,
        };
        if original.source != *source {
            return Err(Error::Conflict);
        }
        self.authorize(&db, principal, &original.dependencies)?;
        Ok(original)
    }
    /// FTS只产生候选；输出任何preview之前复核实时权威和删除墓碑。
    pub fn search_originals(
        &self,
        principal: &str,
        query: &str,
        limit: usize,
    ) -> Result<Vec<Original>> {
        self.search_originals_excluding(principal, query, limit, &[])
    }
    /// 词法搜索原文并排除 visible 的稳定来源身份，排除覆盖同身份的所有修订
    ///
    /// 授权和参数边界与 search_originals_selected 一致
    pub fn search_originals_excluding(
        &self,
        principal: &str,
        query: &str,
        limit: usize,
        visible: &[SourceRef],
    ) -> Result<Vec<Original>> {
        self.search_originals_selected(principal, query, limit, visible, None)
    }
    /// 按 kind 搜索且在截断前排除 visible，返回已授权的原文副本
    ///
    /// query 必须非空且不超过 4096 字节，limit 为 1..=10051，否则 Invalid
    /// 候选按来源排序，读取时检查精确修订、依赖与墓碑；失败候选不占名额
    pub fn search_originals_selected(
        &self,
        principal: &str,
        query: &str,
        limit: usize,
        visible: &[SourceRef],
        kind: Option<ArchiveKind>,
    ) -> Result<Vec<Original>> {
        self.search_originals_filtered(
            principal,
            query,
            limit,
            visible,
            kind,
            |_| Ok(true),
        )
    }

    /// 在实时授权后、截断前执行宿主的纯元数据约束。
    /// 过滤器不得请求网络或发布写入；失败直接传播，不返回部分页面。
    pub fn search_originals_filtered(
        &self,
        principal: &str,
        query: &str,
        limit: usize,
        visible: &[SourceRef],
        kind: Option<ArchiveKind>,
        eligible: impl Fn(&Original) -> Result<bool>,
    ) -> Result<Vec<Original>> {
        if query.trim().is_empty()
            || query.len() > 4096
            || !(1..=10051).contains(&limit)
        {
            return Err(Error::Invalid("档案query/limit边界".into()));
        }
        let db = self.db.borrow();
        let mut statement = db.prepare(
            "SELECT o.reference FROM originals o JOIN original_fts f \
             ON o.source=f.source WHERE original_fts MATCH ?1 \
             AND (?3=0 OR (?3=1 AND json_extract(o.reference,'$.session')!='git_commit') \
                 OR (?3=2 AND json_extract(o.reference,'$.session')='git_commit')) \
             UNION SELECT o.reference FROM originals o JOIN original_fts f \
             ON o.source=f.source WHERE instr(lower(f.content),lower(?2))>0 \
             AND (?3=0 OR (?3=1 AND json_extract(o.reference,'$.session')!='git_commit') \
                 OR (?3=2 AND json_extract(o.reference,'$.session')='git_commit')) \
             ORDER BY reference",
        )?;
        let literal = format!("\"{}\"", query.replace('"', "\"\""));
        let kind = match kind {
            None => 0,
            Some(ArchiveKind::Message) => 1,
            Some(ArchiveKind::GitCommit) => 2,
        };
        let refs = statement
            .query_map(params![literal, query, kind], |row| {
                row.get::<_, String>(0)
            })?;
        let mut output = Vec::new();
        let visible = visible
            .iter()
            .map(crate::store::source_key)
            .collect::<Result<std::collections::BTreeSet<_>>>()?;
        for reference in refs {
            let source = serde_json::from_str(&reference?)?;
            if visible.contains(&crate::store::source_key(&source)?) {
                continue;
            }
            if let Ok(original) = self.original(principal, &source) {
                if !eligible(&original)? {
                    continue;
                }
                output.push(original);
                if output.len() >= limit.min(10051) {
                    break;
                }
            }
        }
        Ok(output)
    }
    /// 查询 source 稳定身份的墓碑，不返回正文且不授予该来源的读取权限
    ///
    /// 墓碑覆盖所有修订；数据库失败返回 Storage
    pub fn source_deleted(&self, source: &SourceRef) -> Result<bool> {
        Ok(self.db.borrow().query_row(
            "SELECT EXISTS(SELECT 1 FROM tombstones WHERE source=?1)",
            [crate::store::source_key(source)?],
            |row| row.get(0),
        )?)
    }
}
pub(crate) fn dependencies(
    db: &rusqlite::Connection,
    source: &SourceRef,
) -> Result<Vec<SourceRef>> {
    let mut query = db.prepare(
        "SELECT reference FROM original_dependencies WHERE source=?1 ORDER BY dependency",
    )?;
    let rows = query.query_map([crate::store::source_key(source)?], |row| {
        row.get::<_, String>(0)
    })?;
    rows.map(|row| Ok(serde_json::from_str(&row?)?)).collect()
}
