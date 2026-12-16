//! Exact provenance queries use the message and ordinal indexes.
use super::*;

#[derive(Clone, Copy)]
pub(crate) enum MetadataKey {
    Message(u64),
    Ordinal(u64),
}

impl HistoryStore {
    /// Read one visible source header without opening any body chunk.
    pub(crate) fn lookup_metadata(
        &self,
        view: &FrozenView,
        address: MetadataKey,
    ) -> HistoryResult<Option<MessageMetadata>> {
        let seq = self.check_view(view)?;
        let (column, value) = match address {
            MetadataKey::Message(value) => ("message", value),
            MetadataKey::Ordinal(value) => ("ordinal", value),
        };
        let sql = format!(
            "SELECT ordinal,version,created,substr(source,1,?5),length(source)
             FROM messages m
             WHERE project=?1 AND session=?2 AND {column}=?3 AND created<=?4
               AND NOT EXISTS(SELECT 1 FROM tombstones t
                 WHERE t.project=m.project AND t.session=m.session
                   AND t.message=m.message AND t.deleted<=?4)"
        );
        let mut statement =
            self.connection.prepare_cached(&sql).map_err(sql_error)?;
        let mut rows = statement
            .query(params![
                view.scope.project,
                key(view.scope.session),
                key(value),
                seq,
                self.metadata_bytes,
            ])
            .map_err(sql_error)?;
        rows.next()
            .map_err(sql_error)?
            .map(|row| metadata(row, self.metadata_bytes))
            .transpose()
    }
}
