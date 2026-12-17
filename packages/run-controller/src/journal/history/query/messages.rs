//! Complete, contiguous message reads through the Journal owner's frozen view.
use super::*;
use magumu_session_api::source_work::OwnedSourceSegment;
use magumu_session_api::{Message, SourceEntry, SourcePart, SourceRef};
use rusqlite::types::ValueRef;

impl HistoryStore {
    pub(crate) fn read_messages(
        &self,
        view: &FrozenView,
        sources: Vec<SourceEntry>,
        max_bytes: usize,
    ) -> HistoryResult<OwnedSourceSegment> {
        if !(1..=MAX_MESSAGE_BATCH_ITEMS).contains(&sources.len())
            || !(1..=MAX_MESSAGE_BATCH_BYTES).contains(&max_bytes)
        {
            return Err(HistoryError::InvalidBudget);
        }
        let start = sources[0].ordinal;
        check_sources(view, start, &sources)?;
        let seq = self.check_view(view)?;
        let mut reader = MessageReader::new(self, view, seq)?;
        let mut batch = OwnedSourceSegment {
            start,
            messages: Vec::with_capacity(sources.len()),
            sources: Vec::with_capacity(sources.len()),
        };
        let mut remaining = max_bytes;
        for source in sources {
            let size = reader.size(&source)?;
            if size > remaining {
                if batch.messages.is_empty() {
                    return Err(HistoryError::BudgetExceeded);
                }
                break;
            }
            batch.messages.push(reader.body(&source, size)?);
            batch.sources.push(source);
            remaining -= size;
        }
        Ok(batch)
    }
}

fn check_sources(
    view: &FrozenView,
    start: usize,
    sources: &[SourceEntry],
) -> HistoryResult<()> {
    if sources.iter().enumerate().any(|(offset, source)| {
        start.checked_add(offset) != Some(source.ordinal)
            || source.reference.project.id != view.scope.project
            || source.reference.session != view.scope.session
            || source.reference.part != SourcePart::Message
    }) {
        return Err(HistoryError::InvalidCursor);
    }
    Ok(())
}

struct MessageReader<'a> {
    view: &'a FrozenView,
    seq: i64,
    metadata_bytes: usize,
    head: rusqlite::CachedStatement<'a>,
    chunks: rusqlite::CachedStatement<'a>,
}

impl<'a> MessageReader<'a> {
    fn new(
        store: &'a HistoryStore,
        view: &'a FrozenView,
        seq: i64,
    ) -> HistoryResult<Self> {
        let head = store
            .connection
            .prepare_cached(
                "SELECT substr(m.source,1,?5),length(m.source),t.deleted,
                    c.chunk,c.byte_offset,length(c.data),c.ends,\
                    typeof(c.data)='blob',m.message
             FROM messages m
             LEFT JOIN tombstones t USING(project,session,message)
             LEFT JOIN chunks c ON c.project=m.project AND c.session=m.session
               AND c.message=m.message AND c.field=0 AND c.chunk=(
                 SELECT max(tail.chunk) FROM chunks tail
                 WHERE tail.project=m.project AND tail.session=m.session
                   AND tail.message=m.message AND tail.field=0)
             WHERE m.project=?1 AND m.session=?2 AND m.ordinal=?3
               AND m.created<=?4",
            )
            .map_err(sql_error)?;
        let chunks = store
            .connection
            .prepare_cached(
                "SELECT chunk,byte_offset,data,ends FROM chunks
             WHERE project=?1 AND session=?2 AND message=?3 AND field=0
             ORDER BY chunk",
            )
            .map_err(sql_error)?;
        Ok(Self {
            view,
            seq,
            metadata_bytes: store.metadata_bytes,
            head,
            chunks,
        })
    }

    fn size(&mut self, source: &SourceEntry) -> HistoryResult<usize> {
        let ordinal = u64::try_from(source.ordinal)
            .map_err(|_| HistoryError::InvalidCursor)?;
        let mut rows = self
            .head
            .query(params![
                self.view.scope.project,
                key(self.view.scope.session),
                key(ordinal),
                self.seq,
                self.metadata_bytes,
            ])
            .map_err(sql_error)?;
        let row = rows
            .next()
            .map_err(sql_error)?
            .ok_or(HistoryError::MissingSource)?;
        let deleted: Option<i64> = row.get(2).map_err(sql_error)?;
        if deleted.is_some_and(|deleted| deleted <= self.seq) {
            return Err(HistoryError::SourceDeleted);
        }
        let size: usize = row.get(1).map_err(sql_error)?;
        if size > self.metadata_bytes {
            return Err(HistoryError::BudgetExceeded);
        }
        let saved: SourceRef = serde_json::from_slice(blob(row, 0)?)
            .map_err(|_| HistoryError::StorageCorrupt)?;
        if saved != source.reference || decode(blob(row, 8)?)? != saved.message
        {
            return Err(HistoryError::InvalidCursor);
        }
        message_end(row)
    }

    fn body(
        &mut self,
        source: &SourceEntry,
        size: usize,
    ) -> HistoryResult<Message> {
        let mut rows = self
            .chunks
            .query(params![
                self.view.scope.project,
                key(self.view.scope.session),
                key(source.reference.message),
            ])
            .map_err(sql_error)?;
        let mut bytes = Vec::with_capacity(size);
        let mut next = 0;
        while let Some(row) = rows.next().map_err(sql_error)? {
            let chunk: usize = row.get(0).map_err(sql_error)?;
            let offset: usize = row.get(1).map_err(sql_error)?;
            let data = blob(row, 2)?;
            let ends: i64 = row.get(3).map_err(sql_error)?;
            if chunk != next
                || offset != bytes.len()
                || ends != 1
                || data.is_empty()
                || data.len() > size - bytes.len()
            {
                return Err(HistoryError::StorageCorrupt);
            }
            bytes.extend_from_slice(data);
            next += 1;
        }
        if bytes.len() != size {
            return Err(HistoryError::StorageCorrupt);
        }
        let message = serde_json::from_slice(&bytes)
            .map_err(|_| HistoryError::StorageCorrupt)?;
        let digest =
            magumu_context::json_fingerprint(std::slice::from_ref(&message))
                .map_err(|_| HistoryError::StorageCorrupt)?;
        if digest != source.reference.digest {
            return Err(HistoryError::InvalidCursor);
        }
        Ok(message)
    }
}

fn message_end(row: &rusqlite::Row<'_>) -> HistoryResult<usize> {
    let chunk: Option<usize> = row.get(3).map_err(sql_error)?;
    let Some(chunk) = chunk else {
        return Err(HistoryError::StorageCorrupt);
    };
    let offset: usize = row.get(4).map_err(sql_error)?;
    let size: usize = row.get(5).map_err(sql_error)?;
    let ends: i64 = row.get(6).map_err(sql_error)?;
    let is_blob: bool = row.get(7).map_err(sql_error)?;
    if !is_blob || ends != 1 || size == 0 || (chunk == 0) != (offset == 0) {
        return Err(HistoryError::StorageCorrupt);
    }
    offset.checked_add(size).ok_or(HistoryError::StorageCorrupt)
}

fn blob<'a>(
    row: &'a rusqlite::Row<'_>,
    column: usize,
) -> HistoryResult<&'a [u8]> {
    match row.get_ref(column).map_err(sql_error)? {
        ValueRef::Blob(bytes) => Ok(bytes),
        _ => Err(HistoryError::StorageCorrupt),
    }
}
