//! 正文按固定大小块寻址，SQL substr 只读取本页剩余字节。
use super::*;
use crate::journal::entities::codec::CHUNK_BYTES;

impl Query<'_> {
    pub(super) fn read(
        &self,
        view: &EntityView,
        key: &EntityKey,
        cursor: Option<&EntityBodyCursor>,
        limit: PageBudget,
    ) -> HistoryResult<EntityBodyPage> {
        budget(limit)?;
        self.check(view)?;
        if cursor.is_some_and(|c| c.view != *view || c.key != *key) {
            return Err(HistoryError::InvalidCursor);
        }
        let saved: Option<(u64, bool, u64)> = self
            .0
            .connection
            .query_row(
                "SELECT generation,deleted,bytes FROM entity_versions
             WHERE namespace=?1 AND owner=?2 AND k=?3 AND generation<=?4
             ORDER BY generation DESC LIMIT 1",
                params![key.namespace, key.owner, key.key, view.generation],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()
            .map_err(sql)?;
        let (version, deleted, length) =
            saved.ok_or(HistoryError::MissingSource)?;
        if deleted {
            return Err(HistoryError::SourceDeleted);
        }
        let offset = cursor.map_or(0, |c| c.byte_offset);
        if let Some(c) = cursor
            && (c.view != *view
                || c.key != *key
                || c.version != version
                || offset >= length
                || c.binding
                    != self
                        .sign("entity-body", &(view, key, version, offset))?)
        {
            return Err(HistoryError::InvalidCursor);
        }
        let mut bytes = Vec::new();
        let mut position = offset;
        let mut consumed = 0;
        while position < length
            && consumed < limit.items
            && bytes.len() < limit.bytes
        {
            let ordinal = position / CHUNK_BYTES as u64;
            let within = position % CHUNK_BYTES as u64;
            let count = (limit.bytes - bytes.len())
                .min(CHUNK_BYTES - within as usize)
                .min((length - position).min(CHUNK_BYTES as u64) as usize);
            let (data, size): (Vec<u8>, u64) = self
                .0
                .connection
                .query_row(
                    "SELECT substr(body,?6,?7),length(body)
                 FROM entity_version_chunks
                 WHERE namespace=?1 AND owner=?2 AND k=?3
                   AND generation=?4 AND ordinal=?5",
                    params![
                        key.namespace,
                        key.owner,
                        key.key,
                        version,
                        ordinal,
                        within + 1,
                        count
                    ],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()
                .map_err(sql)?
                .ok_or(HistoryError::StorageCorrupt)?;
            let expected =
                (length - ordinal * CHUNK_BYTES as u64).min(CHUNK_BYTES as u64);
            if size != expected || data.len() != count {
                return Err(HistoryError::StorageCorrupt);
            }
            position += data.len() as u64;
            bytes.extend_from_slice(&data);
            consumed += 1;
        }
        let next = if position < length {
            Some(EntityBodyCursor {
                binding: self
                    .sign("entity-body", &(view, key, version, position))?,
                view: view.clone(),
                key: key.clone(),
                version,
                byte_offset: position,
            })
        } else {
            None
        };
        Ok(EntityBodyPage { bytes, next })
    }
}
