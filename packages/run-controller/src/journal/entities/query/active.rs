//! 活动索引只接受当前根，读取事务内核对根并签发续读位置。
use super::*;
use crate::journal::entities::store::active;

impl Query<'_> {
    pub(super) fn active(
        &self,
        view: &EntityView,
        kind: ActiveKind,
        cursor: Option<&ActiveCursor>,
        limit: PageBudget,
    ) -> HistoryResult<ActivePage> {
        // 根核对与目录查询共用 SQLite 读取快照。
        let transaction =
            self.0.connection.unchecked_transaction().map_err(sql)?;
        if self.latest()? != *view {
            return Err(HistoryError::Conflict);
        }
        budget(limit)?;
        if let Some(cursor) = cursor {
            self.check_active_cursor(view, kind, cursor)?;
        }
        let directory = active::directory(
            &transaction,
            kind,
            cursor.map(|cursor| &cursor.after),
            limit,
        )?;
        let next = if directory.more {
            let after = directory
                .items
                .last()
                .ok_or(HistoryError::StorageCorrupt)?
                .key
                .clone();
            Some(ActiveCursor {
                binding: self.sign("entity-active", &(view, kind, &after))?,
                view: view.clone(),
                kind,
                after,
            })
        } else {
            None
        };
        let page = ActivePage {
            items: directory.items,
            bytes: directory.bytes,
            next,
        };
        transaction.commit().map_err(sql)?;
        Ok(page)
    }

    fn check_active_cursor(
        &self,
        view: &EntityView,
        kind: ActiveKind,
        cursor: &ActiveCursor,
    ) -> HistoryResult<()> {
        if cursor.view != *view
            || cursor.kind != kind
            || cursor.binding.len() != 32
            || cursor.after.namespace.is_empty()
            || cursor.after.namespace.len() > 64
            || cursor.after.owner.len() > 20
            || cursor.after.key.is_empty()
            || cursor.after.key.len() > 20
        {
            return Err(HistoryError::InvalidCursor);
        }
        let binding =
            self.sign("entity-active", &(view, kind, &cursor.after))?;
        if cursor.binding != binding {
            return Err(HistoryError::InvalidCursor);
        }
        Ok(())
    }
}
