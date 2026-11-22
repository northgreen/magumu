use crate::*;
use rusqlite::{OptionalExtension, TransactionBehavior, params};

impl KnowledgeStore {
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
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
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

    pub fn heartbeat(&self, lease: &JobLease, now_ms: u64, ttl_ms: u64) -> Result<()> {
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

    pub fn release_lease(&self, lease: &JobLease) -> Result<()> {
        self.db.borrow().execute(
            "UPDATE leases SET expires=0 WHERE job=?1 AND holder=?2 AND generation=?3",
            params![lease.job, lease.holder, lease.generation],
        )?;
        Ok(())
    }

    pub fn publications(&self, principal: &str) -> Result<Vec<Publication>> {
        let db = self.db.borrow();
        let mut statement = db.prepare("SELECT payload FROM publications ORDER BY rowid")?;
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

pub(crate) fn check_lease(db: &rusqlite::Connection, lease: &JobLease, now_ms: u64) -> Result<()> {
    let valid: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM leases WHERE job=?1 AND holder=?2 AND generation=?3 AND expires>?4)",
        params![lease.job, lease.holder, lease.generation, now_ms], |row| row.get(0),
    )?;
    if !valid {
        return Err(Error::LeaseLost);
    }
    Ok(())
}
