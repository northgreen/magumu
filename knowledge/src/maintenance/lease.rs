//! SQLite 跨进程任务租约；holder 与 generation 共同阻止旧执行者提交
use crate::*;
use rusqlite::{OptionalExtension, TransactionBehavior, params};

impl KnowledgeStore {
    /// 申请 job 的独占租约，按 now_ms 和 ttl_ms 生成截止时间
    ///
    /// 空身份/零 TTL 为 Invalid，未到期的已有租约为 LeaseLost
    /// 过期接管增加 generation；必须在发布和心跳时传回完整回执
    pub fn acquire_lease(
        &self,
        job: &str,
        holder: &str,
        now_ms: u64,
        ttl_ms: u64,
    ) -> Result<JobLease> {
        if job.is_empty() || holder.is_empty() || ttl_ms == 0 {
            return Err(Error::Invalid("任务/holder/ttl无效".into()));
        }
        let expires = now_ms.checked_add(ttl_ms).ok_or(Error::Budget)?;
        let mut db = self.db.borrow_mut();
        let tx =
            db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let previous: Option<(u64, u64)> = tx
            .query_row(
                "SELECT generation,expires FROM leases WHERE job=?1",
                [job],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        if previous.is_some_and(|(_, expires)| expires > now_ms) {
            return Err(Error::LeaseLost);
        }
        let generation = previous.map_or(1, |(generation, _)| generation + 1);
        tx.execute(
            "INSERT OR REPLACE INTO leases VALUES(?1,?2,?3,?4)",
            params![job, holder, generation, expires],
        )?;
        tx.commit()?;
        Ok(JobLease {
            job: job.into(),
            holder: holder.into(),
            generation,
            expires_ms: expires,
        })
    }

    /// 仅延长仍有效的同 holder/generation 租约；已过期或被接管为 LeaseLost
    ///
    /// 以数据库当前 expires 为权威，不要求修改调用方持有的初始截止时间
    pub fn heartbeat(
        &self,
        lease: &JobLease,
        now_ms: u64,
        ttl_ms: u64,
    ) -> Result<()> {
        let expires = now_ms.checked_add(ttl_ms).ok_or(Error::Budget)?;
        let count = self.db.borrow().execute(
            "UPDATE leases SET expires=?4 WHERE job=?1 AND holder=?2 AND generation=?3 AND expires>?5",
            params![lease.job, lease.holder, lease.generation, expires, now_ms],
        )?;
        if count != 1 {
            return Err(Error::LeaseLost);
        }
        Ok(())
    }

    /// 将匹配 holder/generation 的租约到期；陈旧回执不影响新租约
    ///
    /// 已不匹配仍成功，便于取消/drop 清理；SQLite 失败仍返回 Storage
    pub fn release_lease(&self, lease: &JobLease) -> Result<()> {
        self.db.borrow().execute(
            "UPDATE leases SET expires=0 WHERE job=?1 AND holder=?2 AND generation=?3",
            params![lease.job, lease.holder, lease.generation],
        )?;
        Ok(())
    }

    /// 按发布顺序返回 principal 当前仍获授权的持久 handoff
    ///
    /// 撤权/删除来源的历史发布被跳过，不能借摘要旁路原文权限
    pub fn publications(&self, principal: &str) -> Result<Vec<Publication>> {
        let db = self.db.borrow();
        let mut statement =
            db.prepare("SELECT payload FROM publications ORDER BY rowid")?;
        let rows = statement.query_map([], |row| row.get::<_, String>(0))?;
        let mut publications = Vec::new();
        for row in rows {
            let publication: Publication = serde_json::from_str(&row?)?;
            // 不给已撤权/删除的历史摘要提供旁路预览
            if self.authorize(&db, principal, &publication.sources).is_ok() {
                publications.push(publication);
            }
        }
        Ok(publications)
    }
}

pub(crate) fn check_lease(
    db: &rusqlite::Connection,
    lease: &JobLease,
    now_ms: u64,
) -> Result<()> {
    let valid: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM leases WHERE job=?1 AND holder=?2 AND generation=?3 AND expires>?4)",
        params![lease.job, lease.holder, lease.generation, now_ms], |row| row.get(0),
    )?;
    if !valid {
        return Err(Error::LeaseLost);
    }
    Ok(())
}
