use super::*;
mod lookup;
mod messages;
pub(crate) use lookup::MetadataKey;
mod reverse;
mod window;

impl HistoryStore {
    /// 固定水位下按 ordinal 键集读取有界来源目录。
    pub(crate) fn directory(
        &self,
        view: &FrozenView,
        cursor: Option<&MetadataCursor>,
        budget: PageBudget,
    ) -> HistoryResult<MetadataPage> {
        let seq = self.check_view(view)?;
        let limit = page_limit(budget)?;
        if cursor.is_some_and(|cursor| cursor.view != *view) {
            return Err(HistoryError::InvalidCursor);
        }
        let after = cursor.map_or(0, |cursor| cursor.after_ordinal);
        let mut statement = self
            .connection
            .prepare(
                "SELECT ordinal,version,created,
               substr(source,1,?7),length(source)
             FROM messages m
             WHERE project=?1 AND session=?2 AND created<=?3
               AND ordinal>=?4 AND (?5 OR ordinal<>?4)
               AND NOT EXISTS(SELECT 1 FROM tombstones t
                 WHERE t.project=m.project AND t.session=m.session
                   AND t.message=m.message AND t.deleted<=?3)
             ORDER BY ordinal LIMIT ?6",
            )
            .map_err(sql_error)?;
        let mut rows = statement
            .query(params![
                view.scope.project,
                key(view.scope.session),
                seq,
                key(after),
                cursor.is_none(),
                limit,
                self.metadata_bytes,
            ])
            .map_err(sql_error)?;
        let mut page = MetadataPage {
            items: vec![],
            bytes: 0,
            next: None,
        };
        while let Some(row) = rows.next().map_err(sql_error)? {
            if page.items.len() == budget.items {
                page.next = metadata_next(view, &page.items);
                break;
            }
            let item = metadata(row, self.metadata_bytes)?;
            let encoded = chunks::bounded_json(&item, self.metadata_bytes)?;
            if encoded.len() > budget.bytes - page.bytes {
                if page.items.is_empty() {
                    return Err(HistoryError::BudgetExceeded);
                }
                page.next = metadata_next(view, &page.items);
                break;
            }
            page.bytes += encoded.len();
            page.items.push(item);
        }
        Ok(page)
    }

    /// 查询视图中原文实体的版本；删除版本返回明确删除错误。
    pub(crate) fn version(
        &self,
        view: &FrozenView,
        message: u64,
    ) -> HistoryResult<u64> {
        let seq = self.check_view(view)?;
        let saved: Option<(Vec<u8>, Option<i64>)> = self
            .connection
            .query_row(
                "SELECT m.version,t.deleted FROM messages m
             LEFT JOIN tombstones t ON t.project=m.project
               AND t.session=m.session AND t.message=m.message
               AND t.deleted<=?4
             WHERE m.project=?1 AND m.session=?2 AND m.message=?3
               AND m.created<=?4",
                params![
                    view.scope.project,
                    key(view.scope.session),
                    key(message),
                    seq
                ],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(sql_error)?;
        match saved {
            None => Err(HistoryError::MissingSource),
            Some((_, Some(_))) => Err(HistoryError::SourceDeleted),
            Some((version, None)) => decode(&version),
        }
    }

    /// 通过最后一块的元数据计算序列化 Message 的字节数。
    pub(crate) fn message_size(
        &self,
        view: &FrozenView,
        message: u64,
    ) -> HistoryResult<u64> {
        self.version(view, message)?;
        let (chunk, offset, size, ends, blob): (u64, i64, i64, i64, bool) = self
            .connection
            .query_row(
                "SELECT chunk,byte_offset,length(data),ends,typeof(data)='blob'
                 FROM chunks
                 WHERE project=?1 AND session=?2 AND message=?3 AND field=?4
                 ORDER BY chunk DESC LIMIT 1",
                params![
                    view.scope.project,
                    key(view.scope.session),
                    key(message),
                    field_number(BodyField::Message),
                ],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                    ))
                },
            )
            .map_err(sql_error)?;
        if !blob
            || ends != 1
            || size <= 0
            || offset < 0
            || (chunk == 0) != (offset == 0)
        {
            return Err(HistoryError::StorageCorrupt);
        }
        sequence(
            offset
                .checked_add(size)
                .ok_or(HistoryError::StorageCorrupt)?,
        )
    }

    /// 用 SQL 块范围查询正文，结果同时受条数和原文字节预算约束。
    pub(crate) fn read(
        &self,
        view: &FrozenView,
        message: u64,
        field: BodyField,
        cursor: Option<&BodyCursor>,
        budget: PageBudget,
    ) -> HistoryResult<BodyPage> {
        let limit = page_limit(budget)?;
        if cursor.is_some_and(|cursor| {
            cursor.view != *view
                || cursor.message != message
                || cursor.field != field
        }) {
            return Err(HistoryError::InvalidCursor);
        }
        self.version(view, message)?;
        let start = cursor.map_or(0, |cursor| cursor.next_chunk);
        let start =
            i64::try_from(start).map_err(|_| HistoryError::InvalidCursor)?;
        self.check_chunk_start(view, message, field, start)?;
        let mut statement = self
            .connection
            .prepare(
                "SELECT chunk,substr(data,1,?5),length(data),ends FROM chunks
             WHERE project=?1 AND session=?2 AND message=?3
               AND field=?4 AND chunk>=?6
             ORDER BY chunk LIMIT ?7",
            )
            .map_err(sql_error)?;
        let mut rows = statement
            .query(params![
                view.scope.project,
                key(view.scope.session),
                key(message),
                field_number(field),
                budget.bytes,
                start,
                limit,
            ])
            .map_err(sql_error)?;
        let mut bytes = Vec::new();
        let mut complete = (0, start);
        let mut consumed = 0;
        let mut more = false;
        while let Some(row) = rows.next().map_err(sql_error)? {
            let size: usize = row.get(2).map_err(sql_error)?;
            if consumed == budget.items || size > budget.bytes - bytes.len() {
                more = true;
                break;
            }
            let data: Vec<u8> = row.get(1).map_err(sql_error)?;
            bytes.extend_from_slice(&data);
            consumed += 1;
            if row.get::<_, bool>(3).map_err(sql_error)? {
                let chunk: i64 = row.get(0).map_err(sql_error)?;
                complete = (bytes.len(), chunk + 1);
            }
        }
        if more && complete.1 == start {
            return Err(HistoryError::BudgetExceeded);
        }
        if !more && complete.0 != bytes.len() {
            return Err(HistoryError::StorageCorrupt);
        }
        bytes.truncate(complete.0);
        Ok(BodyPage {
            bytes,
            next: more.then(|| BodyCursor {
                view: view.clone(),
                message,
                field,
                next_chunk: complete.1 as u64,
            }),
        })
    }

    fn check_chunk_start(
        &self,
        view: &FrozenView,
        message: u64,
        field: BodyField,
        start: i64,
    ) -> HistoryResult<()> {
        if start == 0 {
            return Ok(());
        }
        let valid: bool = self
            .connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM chunks
             WHERE project=?1 AND session=?2 AND message=?3
               AND field=?4 AND chunk=?5 AND ends=1)",
                params![
                    view.scope.project,
                    key(view.scope.session),
                    key(message),
                    field_number(field),
                    start - 1
                ],
                |row| row.get(0),
            )
            .map_err(sql_error)?;
        if !valid {
            return Err(HistoryError::InvalidCursor);
        }
        Ok(())
    }
}

fn field_number(field: BodyField) -> i64 {
    match field {
        BodyField::Message => 0,
        BodyField::Content => 1,
    }
}

fn page_limit(budget: PageBudget) -> HistoryResult<i64> {
    if budget.items == 0 || budget.bytes == 0 {
        return Err(HistoryError::InvalidBudget);
    }
    let items = budget
        .items
        .checked_add(1)
        .and_then(|value| i64::try_from(value).ok());
    if i32::try_from(budget.bytes).is_err() {
        return Err(HistoryError::InvalidBudget);
    }
    items.ok_or(HistoryError::InvalidBudget)
}

fn metadata_next(
    view: &FrozenView,
    items: &[MessageMetadata],
) -> Option<MetadataCursor> {
    items.last().map(|item| MetadataCursor {
        view: view.clone(),
        after_ordinal: item.ordinal,
    })
}

fn metadata(
    row: &rusqlite::Row<'_>,
    limit: usize,
) -> HistoryResult<MessageMetadata> {
    let size: usize = row.get(4).map_err(sql_error)?;
    if size > limit {
        return Err(HistoryError::BudgetExceeded);
    }
    let source: Vec<u8> = row.get(3).map_err(sql_error)?;
    #[derive(serde::Deserialize)]
    struct Stored {
        #[serde(default)]
        presentation: Option<magumu_session_api::history::HistoryPresentation>,
    }
    let stored: Stored = serde_json::from_slice(&source)
        .map_err(|_| HistoryError::StorageCorrupt)?;
    Ok(MessageMetadata {
        presentation: stored.presentation,
        source: serde_json::from_slice(&source)
            .map_err(|_| HistoryError::StorageCorrupt)?,
        ordinal: decode(&row.get::<_, Vec<u8>>(0).map_err(sql_error)?)?,
        entity_version: decode(&row.get::<_, Vec<u8>>(1).map_err(sql_error)?)?,
        created_at: sequence(row.get(2).map_err(sql_error)?)?,
    })
}
