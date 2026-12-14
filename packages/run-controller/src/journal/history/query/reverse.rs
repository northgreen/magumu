use super::*;

impl HistoryStore {
    /// Seek backwards within Content while returning bytes in original order.
    pub(crate) fn read_content_before(
        &self,
        view: &FrozenView,
        message: u64,
        before_chunk: Option<u64>,
        budget: PageBudget,
    ) -> HistoryResult<ContentPage> {
        let limit = page_limit(budget)? - 1;
        self.version(view, message)?;
        let field = BodyField::Content;
        let before = match before_chunk {
            Some(chunk) => {
                let bound = i64::try_from(chunk)
                    .map_err(|_| HistoryError::InvalidCursor)?;
                self.check_chunk_start(view, message, field, bound)?;
                bound
            }
            None => i64::MAX,
        };
        let mut statement = self
            .connection
            .prepare(
                "SELECT c.chunk, c.byte_offset, length(c.data), c.ends,
                    CASE WHEN length(c.data)<=?7 THEN c.data END, p.ends
             FROM chunks c LEFT JOIN chunks p
               ON (p.project,p.session,p.message,p.field,p.chunk) =
                  (c.project,c.session,c.message,c.field,c.chunk-1)
             WHERE c.project=?1 AND c.session=?2 AND c.message=?3
               AND c.field=?4 AND c.chunk<?5 ORDER BY c.chunk DESC LIMIT ?6",
            )
            .map_err(sql_error)?;
        let mut rows = statement
            .query(params![
                view.scope.project,
                key(view.scope.session),
                key(message),
                field_number(field),
                before,
                limit,
                budget.bytes,
            ])
            .map_err(sql_error)?;
        let (bytes, start_chunk, start_byte) = collect_page(&mut rows, budget)?;
        let next = match before_chunk {
            Some(chunk)
                if self.content_chunk_exists(view, message, before)? =>
            {
                Some(BodyCursor {
                    view: view.clone(),
                    message,
                    field,
                    next_chunk: chunk,
                })
            }
            _ => None,
        };
        Ok(ContentPage {
            bytes,
            start_byte,
            start_chunk,
            next,
        })
    }

    fn content_chunk_exists(
        &self,
        view: &FrozenView,
        message: u64,
        chunk: i64,
    ) -> HistoryResult<bool> {
        self.connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM chunks
                 WHERE project=?1 AND session=?2 AND message=?3
                   AND field=?4 AND chunk=?5)",
                params![
                    view.scope.project,
                    key(view.scope.session),
                    key(message),
                    field_number(BodyField::Content),
                    chunk,
                ],
                |row| row.get(0),
            )
            .map_err(sql_error)
    }
}

fn collect_page(
    rows: &mut rusqlite::Rows<'_>,
    budget: PageBudget,
) -> HistoryResult<(Vec<u8>, u64, u64)> {
    let mut reversed = Vec::new();
    let mut complete = None;
    let mut successor: Option<(u64, u64)> = None;
    while let Some(row) = rows.next().map_err(sql_error)? {
        let chunk: u64 = row.get(0).map_err(sql_error)?;
        let offset: u64 = row.get(1).map_err(sql_error)?;
        let size: usize = row.get(2).map_err(sql_error)?;
        if let Some((next_chunk, next_offset)) = successor {
            if chunk.checked_add(1) != Some(next_chunk)
                || offset.checked_add(size as u64) != Some(next_offset)
            {
                return Err(HistoryError::StorageCorrupt);
            }
        } else if !row.get::<_, bool>(3).map_err(sql_error)? {
            return Err(HistoryError::StorageCorrupt);
        }
        if size > budget.bytes - reversed.len() {
            if successor.is_none() {
                return Err(HistoryError::BudgetExceeded);
            }
            break;
        }
        let data: Vec<u8> = row.get(4).map_err(sql_error)?;
        reversed.extend(data.into_iter().rev());
        successor = Some((chunk, offset));
        let starts_grapheme = if chunk == 0 {
            if offset != 0 {
                return Err(HistoryError::StorageCorrupt);
            }
            true
        } else {
            row.get::<_, Option<bool>>(5)
                .map_err(sql_error)?
                .ok_or(HistoryError::StorageCorrupt)?
        };
        if starts_grapheme {
            complete = Some((reversed.len(), chunk, offset));
        }
    }
    if successor.is_none() {
        return Ok((Vec::new(), 0, 0));
    }
    let (length, chunk, offset) =
        complete.ok_or(HistoryError::BudgetExceeded)?;
    reversed.truncate(length);
    reversed.reverse();
    std::str::from_utf8(&reversed).map_err(|_| HistoryError::StorageCorrupt)?;
    Ok((reversed, chunk, offset))
}
