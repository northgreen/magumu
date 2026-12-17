//! Storage-only facts for selecting archived messages before loading bodies.
use super::*;
use magumu_context::ProjectionMessageFacts;
use magumu_session_api::ToolCall;
use serde::{Deserialize, Serialize, Serializer};

/// Exact facts from the complete archived message, in original call order.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[serde(bound(deserialize = "T: Deserialize<'de>, Calls: Deserialize<'de>"))]
pub(in crate::journal) struct MessageStructure<T = String, Calls = Vec<String>>
{
    pub role: T,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub run: Option<Id>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub result_call_id: Option<T>,
    pub call_ids: Calls,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub replay_domain: Option<T>,
}

impl MessageStructure {
    /// Borrow the facts needed by the context selector without decoding bodies.
    #[allow(dead_code, reason = "archived-slot selection is staged separately")]
    pub(in crate::journal) fn projection_facts(
        &self,
    ) -> ProjectionMessageFacts<'_> {
        ProjectionMessageFacts {
            role: &self.role,
            replay_domain: self.replay_domain.as_deref(),
            has_calls: !self.call_ids.is_empty(),
            run: self.run,
            result_call_id: self.result_call_id.as_deref(),
        }
    }
}

struct CallIds<'a>(&'a [ToolCall]);

impl Serialize for CallIds<'_> {
    fn serialize<S: Serializer>(
        &self,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.0.iter().map(|call| call.id.as_str()))
    }
}

pub(super) fn encode(
    source: &SourceRef,
    message: &Message,
    limit: usize,
) -> HistoryResult<Vec<u8>> {
    let facts = MessageStructure {
        role: message.role.as_str(),
        run: message.run,
        result_call_id: message.call_id.as_deref(),
        call_ids: CallIds(&message.calls),
        replay_domain: message
            .replay
            .as_ref()
            .map(|replay| replay.domain.as_str()),
    };
    match chunks::bounded_json(&(source, facts), limit) {
        // Keep the archive writable for originals with oversized protocol facts.
        // A zero-byte BLOB differs from the NULL of a pre-v4 row.
        Err(HistoryError::BudgetExceeded) => Ok(Vec::new()),
        result => result,
    }
}

/// A source and its structural facts from one frozen archive view.
#[derive(Debug, Serialize)]
pub(in crate::journal) struct StructuredSource {
    pub metadata: MessageMetadata,
    pub structure: Option<MessageStructure>,
}

impl HistoryStore {
    /// Read a forward page without opening any archived body.
    /// A legacy entry has no facts. Oversized facts fail with BudgetExceeded.
    #[allow(dead_code, reason = "archived-slot selection is staged separately")]
    pub(in crate::journal) fn structure_page(
        &self,
        view: &FrozenView,
        cursor: Option<&MetadataCursor>,
        budget: PageBudget,
    ) -> HistoryResult<(Vec<StructuredSource>, Option<MetadataCursor>)> {
        let page = self.directory(view, cursor, budget)?;
        let mut items: Vec<StructuredSource> = Vec::new();
        let mut remaining = budget.bytes;
        for metadata in page.items {
            let structure = self.lookup_structure(view, &metadata.source)?;
            let item = StructuredSource {
                metadata,
                structure,
            };
            match chunks::bounded_json(&item, remaining) {
                Ok(encoded) => remaining -= encoded.len(),
                Err(HistoryError::BudgetExceeded) if !items.is_empty() => {
                    let next = items.last().map(|item| MetadataCursor {
                        view: view.clone(),
                        after_ordinal: item.metadata.ordinal,
                    });
                    return Ok((items, next));
                }
                Err(error) => return Err(error),
            }
            items.push(item);
        }
        Ok((items, page.next))
    }

    /// Read one exact source at the frozen waterline without opening its body.
    /// `None` marks a legacy row; the caller must retain compatibility for it.
    /// The managed owner must check live authorization before invoking this.
    #[allow(dead_code, reason = "archived-slot selection is staged separately")]
    pub(in crate::journal) fn lookup_structure(
        &self,
        view: &FrozenView,
        source: &SourceRef,
    ) -> HistoryResult<Option<MessageStructure>> {
        if source.project.id != view.scope.project
            || source.session != view.scope.session
        {
            return Err(HistoryError::InvalidCursor);
        }
        let seq = self.check_view(view)?;
        let mut statement =
            self.connection.prepare_cached(LOOKUP).map_err(sql_error)?;
        let mut rows = statement
            .query(params![
                view.scope.project,
                key(view.scope.session),
                key(source.message),
                seq,
                self.metadata_bytes
            ])
            .map_err(sql_error)?;
        let row = rows
            .next()
            .map_err(sql_error)?
            .ok_or(HistoryError::MissingSource)?;
        decode_row(row, source, self.metadata_bytes)
    }
}

const LOOKUP: &str = "SELECT t.deleted,
    substr(CAST(m.source AS BLOB),1,?5), length(CAST(m.source AS BLOB)),
    substr(CAST(m.structure AS BLOB),1,?5), length(CAST(m.structure AS BLOB))
    FROM messages m
    LEFT JOIN tombstones t ON (t.project,t.session,t.message) =
        (m.project,m.session,m.message) AND t.deleted<=?4
    WHERE m.project=?1 AND m.session=?2 AND m.message=?3 AND m.created<=?4";

fn decode_row(
    row: &rusqlite::Row<'_>,
    source: &SourceRef,
    limit: usize,
) -> HistoryResult<Option<MessageStructure>> {
    if row.get::<_, Option<i64>>(0).map_err(sql_error)?.is_some() {
        return Err(HistoryError::SourceDeleted);
    }
    if row.get::<_, usize>(2).map_err(sql_error)? > limit {
        return Err(HistoryError::BudgetExceeded);
    }
    let saved: SourceRef = decode_column(row, 1)?;
    if saved != *source {
        return Err(HistoryError::Conflict);
    }
    match row.get::<_, Option<usize>>(4).map_err(sql_error)? {
        None => return Ok(None),
        Some(size) if size == 0 || size > limit => {
            return Err(HistoryError::BudgetExceeded);
        }
        Some(_) => {}
    }
    let (bound, facts): (SourceRef, MessageStructure) = decode_column(row, 3)?;
    if bound != saved {
        return Err(HistoryError::StorageCorrupt);
    }
    Ok(Some(facts))
}

fn decode_column<T: serde::de::DeserializeOwned>(
    row: &rusqlite::Row<'_>,
    column: usize,
) -> HistoryResult<T> {
    let bytes: Vec<u8> = row.get(column).map_err(sql_error)?;
    serde_json::from_slice(&bytes).map_err(|_| HistoryError::StorageCorrupt)
}

#[cfg(test)]
mod tests;
