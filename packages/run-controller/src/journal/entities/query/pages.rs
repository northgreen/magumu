//! 元数据目录及变更的固定上界键集分页。
use super::*;

impl Query<'_> {
    pub(super) fn directory(
        &self,
        view: &EntityView,
        namespace: &str,
        owner: &str,
        cursor: Option<&EntityDirectoryCursor>,
        limit: PageBudget,
    ) -> HistoryResult<EntityDirectoryPage> {
        budget(limit)?;
        self.check(view)?;
        if namespace.len().saturating_add(owner.len()) > limit.bytes {
            return Err(HistoryError::BudgetExceeded);
        }
        if let Some(cursor) = cursor {
            let binding = self.sign(
                "entity-directory",
                &(view, namespace, owner, &cursor.last_key),
            )?;
            if cursor.view != *view
                || cursor.namespace != namespace
                || cursor.owner != owner
                || cursor.binding != binding
            {
                return Err(HistoryError::InvalidCursor);
            }
        }
        let mut page = EntityDirectoryPage {
            items: vec![],
            bytes: 0,
            next: None,
        };
        let mut after = cursor.map(|c| c.last_key.clone());
        loop {
            let remaining = limit.bytes - page.bytes;
            let mut statement = self
                .0
                .connection
                .prepare(
                    "SELECT CASE WHEN length(CAST(v.k AS BLOB))<=?5
                   THEN v.k ELSE '' END,v.generation,v.bytes,
                   substr(v.fingerprint,1,?5),length(v.fingerprint),
                   length(CAST(v.k AS BLOB))
                 FROM entity_versions v
                 WHERE v.namespace=?1 AND v.owner=?2 AND v.generation<=?3
                   AND (?4 IS NULL OR v.k>?4) AND v.deleted=0
                   AND NOT EXISTS(SELECT 1 FROM entity_versions n
                     WHERE n.namespace=v.namespace AND n.owner=v.owner
                       AND n.k=v.k AND n.generation>v.generation
                       AND n.generation<=?3)
                 ORDER BY v.k LIMIT 1",
                )
                .map_err(sql)?;
            let mut rows = statement
                .query(params![
                    namespace,
                    owner,
                    view.generation,
                    after,
                    remaining,
                ])
                .map_err(sql)?;
            let Some(row) = rows.next().map_err(sql)? else {
                break;
            };
            if page.items.len() == limit.items {
                page.next = Some(self.directory_cursor(
                    view,
                    namespace,
                    owner,
                    after.unwrap(),
                )?);
                break;
            }
            let key_bytes: usize = row.get(5).map_err(sql)?;
            let digest_bytes: usize = row.get(4).map_err(sql)?;
            let item = EntityMetadata {
                key: EntityKey {
                    namespace: namespace.into(),
                    owner: owner.into(),
                    key: row.get(0).map_err(sql)?,
                },
                version: row.get(1).map_err(sql)?,
                bytes: row.get(2).map_err(sql)?,
                digest: row.get(3).map_err(sql)?,
            };
            let size = if key_bytes > remaining || digest_bytes > remaining {
                Err(HistoryError::BudgetExceeded)
            } else {
                encoded_size(&item, remaining)
            };
            let Ok(size) = size else {
                if page.items.is_empty() {
                    return Err(HistoryError::BudgetExceeded);
                }
                page.next = Some(self.directory_cursor(
                    view,
                    namespace,
                    owner,
                    after.unwrap(),
                )?);
                break;
            };
            after = Some(item.key.key.clone());
            page.bytes += size;
            page.items.push(item);
        }
        Ok(page)
    }

    fn directory_cursor(
        &self,
        view: &EntityView,
        namespace: &str,
        owner: &str,
        last_key: String,
    ) -> HistoryResult<EntityDirectoryCursor> {
        Ok(EntityDirectoryCursor {
            binding: self.sign(
                "entity-directory",
                &(view, namespace, owner, &last_key),
            )?,
            view: view.clone(),
            namespace: namespace.into(),
            owner: owner.into(),
            last_key,
        })
    }

    pub(super) fn changes(
        &self,
        view: &EntityView,
        lower: u64,
        cursor: Option<&EntityChangeCursor>,
        limit: PageBudget,
    ) -> HistoryResult<EntityChangePage> {
        budget(limit)?;
        self.check(view)?;
        if lower > view.generation {
            return Err(HistoryError::NotDurable);
        }
        if lower != 0 {
            self.root(lower)?;
        }
        if let Some(c) = cursor
            && (c.view != *view
                || c.after_generation != lower
                || c.last_generation <= lower
                || c.last_generation > view.generation
                || c.binding
                    != self.sign(
                        "entity-changes",
                        &(view, lower, c.last_generation, &c.last_key),
                    )?)
        {
            return Err(HistoryError::InvalidCursor);
        }
        let mut generation = cursor.map_or(lower, |c| c.last_generation);
        let mut key = cursor.map_or(
            EntityKey {
                namespace: String::new(),
                owner: String::new(),
                key: String::new(),
            },
            |c| c.last_key.clone(),
        );
        let mut page = EntityChangePage {
            items: vec![],
            bytes: 0,
            next: None,
        };
        loop {
            let remaining = limit.bytes - page.bytes;
            let mut statement = self
                .0
                .connection
                .prepare(
                    "SELECT generation,
                   CASE WHEN length(CAST(namespace AS BLOB))<=?7
                     THEN namespace ELSE '' END,
                   CASE WHEN length(CAST(owner AS BLOB))<=?7
                     THEN owner ELSE '' END,
                   CASE WHEN length(CAST(k AS BLOB))<=?7
                     THEN k ELSE '' END,deleted,bytes,
                    coalesce(substr(fingerprint,1,?7),x''),
                   length(CAST(namespace AS BLOB))
                     +length(CAST(owner AS BLOB))+length(CAST(k AS BLOB))
                     +length(fingerprint)
                 FROM entity_versions WHERE generation>?1 AND generation<=?2
                   AND (generation,namespace,owner,k)>(?3,?4,?5,?6)
                 ORDER BY generation,namespace,owner,k LIMIT 1",
                )
                .map_err(sql)?;
            let mut rows = statement
                .query(params![
                    lower,
                    view.generation,
                    generation,
                    key.namespace,
                    key.owner,
                    key.key,
                    remaining,
                ])
                .map_err(sql)?;
            let Some(row) = rows.next().map_err(sql)? else {
                break;
            };
            let raw_bytes: usize = row.get(7).map_err(sql)?;
            if page.items.len() == limit.items || raw_bytes > remaining {
                if page.items.is_empty() {
                    return Err(HistoryError::BudgetExceeded);
                }
                page.next =
                    Some(self.change_cursor(view, lower, generation, key)?);
                break;
            }
            let item = EntityChange {
                generation: row.get(0).map_err(sql)?,
                deleted: row.get(4).map_err(sql)?,
                metadata: EntityMetadata {
                    key: EntityKey {
                        namespace: row.get(1).map_err(sql)?,
                        owner: row.get(2).map_err(sql)?,
                        key: row.get(3).map_err(sql)?,
                    },
                    version: row.get(0).map_err(sql)?,
                    bytes: row.get(5).map_err(sql)?,
                    digest: row.get(6).map_err(sql)?,
                },
            };
            let Ok(size) = encoded_size(&item, remaining) else {
                if page.items.is_empty() {
                    return Err(HistoryError::BudgetExceeded);
                }
                page.next =
                    Some(self.change_cursor(view, lower, generation, key)?);
                break;
            };
            generation = item.generation;
            key = item.metadata.key.clone();
            page.bytes += size;
            page.items.push(item);
        }
        Ok(page)
    }

    fn change_cursor(
        &self,
        view: &EntityView,
        lower: u64,
        last_generation: u64,
        last_key: EntityKey,
    ) -> HistoryResult<EntityChangeCursor> {
        Ok(EntityChangeCursor {
            binding: self.sign(
                "entity-changes",
                &(view, lower, last_generation, &last_key),
            )?,
            view: view.clone(),
            after_generation: lower,
            last_generation,
            last_key,
        })
    }
}
