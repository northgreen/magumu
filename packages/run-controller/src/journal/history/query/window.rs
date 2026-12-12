//! 读取可视窗口附近的来源；从尾部定位直接走反向索引。
use super::*;

impl HistoryStore {
    /// anchor排他；None按方向定位首部或尾部。结果保持原文正序。
    pub(crate) fn window(
        &self,
        view: &FrozenView,
        anchor: Option<u64>,
        backwards: bool,
        budget: PageBudget,
    ) -> HistoryResult<MetadataWindow> {
        let seq = self.check_view(view)?;
        let limit = page_limit(budget)?;
        // SQL形态只由固定方向选择，业务地址全部通过参数传入。
        let (comparison, direction) = if backwards {
            ("<", "DESC")
        } else {
            (">", "ASC")
        };
        let sql = format!(
            "SELECT ordinal,version,created,
               substr(source,1,?7),length(source)
             FROM messages m
             WHERE project=?1 AND session=?2 AND created<=?3
               AND (?5 OR ordinal {comparison} ?4)
               AND NOT EXISTS(SELECT 1 FROM tombstones t
                 WHERE t.project=m.project AND t.session=m.session
                   AND t.message=m.message AND t.deleted<=?3)
             ORDER BY ordinal {direction} LIMIT ?6"
        );
        let mut statement = self.connection.prepare(&sql).map_err(sql_error)?;
        let mut rows = statement
            .query(params![
                view.scope.project,
                key(view.scope.session),
                seq,
                key(anchor.unwrap_or(0)),
                anchor.is_none(),
                limit,
                self.metadata_bytes,
            ])
            .map_err(sql_error)?;
        let mut page = MetadataWindow {
            items: Vec::new(),
            bytes: 0,
            continuation: None,
        };
        while let Some(row) = rows.next().map_err(sql_error)? {
            if page.items.len() == budget.items {
                page.continuation = page.items.last().map(|item| item.ordinal);
                break;
            }
            let item = metadata(&row, self.metadata_bytes)?;
            let size = chunks::bounded_json(&item, self.metadata_bytes)?.len();
            if size > budget.bytes - page.bytes {
                if page.items.is_empty() {
                    return Err(HistoryError::BudgetExceeded);
                }
                page.continuation = page.items.last().map(|item| item.ordinal);
                break;
            }
            page.bytes += size;
            page.items.push(item);
        }
        if backwards {
            page.items.reverse();
        }
        Ok(page)
    }
}
