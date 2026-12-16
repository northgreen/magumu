use super::{EntityJournal, Query, sql};
use crate::RunState;
use crate::components::journal::session_load::{
    ExactRunPayload, RunPayload, RunPayloadIdentity, RunPayloadPart,
};
use crate::journal::entities::codec::CHUNK_BYTES;
use magumu_session_api::{entity_query::EntityView, history::*};
use rusqlite::{OptionalExtension, params};
use serde::de::DeserializeOwned;
use sha2::{Digest, Sha256};

// Export ABI v2 bounds the encoded size of each complete prompt or request.
const PAYLOAD_BYTES: usize = 16 * 1024 * 1024;
const SCALAR_BYTES: usize = 32;

impl EntityJournal {
    pub(in crate::journal) fn export_run_payload(
        &self,
        view: EntityView,
        expected: RunPayloadIdentity,
        part: RunPayloadPart,
    ) -> HistoryResult<ExactRunPayload> {
        let transaction =
            self.connection().unchecked_transaction().map_err(sql)?;
        let query = Query(self.history());
        query.check(&view)?;
        let run = RunVersion {
            query,
            generation: view.generation,
        };
        let key = expected.run.to_string();
        let owner = run.identity(&key, expected.run)?;
        if owner != expected {
            return Err(HistoryError::Conflict);
        }
        let payload = run.payload(&key, part)?;
        transaction.commit().map_err(sql)?;
        Ok(ExactRunPayload {
            root: view,
            owner,
            payload,
        })
    }
}

struct RunVersion<'a> {
    query: Query<'a>,
    generation: u64,
}

impl RunVersion<'_> {
    fn identity(
        &self,
        key: &str,
        run: u64,
    ) -> HistoryResult<RunPayloadIdentity> {
        let member = self.value::<u64>("runs", "", key, SCALAR_BYTES)?;
        let stored = self.scalar::<u64>(key, "id")?;
        if member != run || stored != run {
            return Err(HistoryError::StorageCorrupt);
        }
        if !matches!(
            self.scalar::<RunState>(key, "state")?,
            RunState::Completed
                | RunState::Cancelled
                | RunState::Failed
                | RunState::Interrupted
        ) {
            return Err(HistoryError::Conflict);
        }
        Ok(RunPayloadIdentity {
            run: stored,
            agent: self.scalar(key, "agent")?,
            task: self.scalar(key, "task")?,
            lease: self.scalar(key, "lease")?,
        })
    }

    fn scalar<T: DeserializeOwned>(
        &self,
        owner: &str,
        key: &str,
    ) -> HistoryResult<T> {
        self.value("run", owner, key, SCALAR_BYTES)
    }

    fn payload(
        &self,
        owner: &str,
        part: RunPayloadPart,
    ) -> HistoryResult<RunPayload> {
        Ok(match part {
            RunPayloadPart::Prompt => RunPayload::Prompt(self.value(
                "run",
                owner,
                "prompt",
                PAYLOAD_BYTES,
            )?),
            RunPayloadPart::Request(ordinal) => RunPayload::Request(
                ordinal,
                self.value(
                    "run.requests",
                    owner,
                    &format!("{ordinal:020}"),
                    PAYLOAD_BYTES,
                )?,
            ),
        })
    }

    fn value<T: DeserializeOwned>(
        &self,
        namespace: &str,
        owner: &str,
        key: &str,
        budget: usize,
    ) -> HistoryResult<T> {
        let version = self.version(namespace, owner, key, budget)?;
        let bytes = self.chunks(namespace, owner, key, &version)?;
        serde_json::from_slice(&bytes).map_err(|_| HistoryError::StorageCorrupt)
    }

    fn version(
        &self,
        namespace: &str,
        owner: &str,
        key: &str,
        budget: usize,
    ) -> HistoryResult<Version> {
        let (generation, deleted, bytes, fingerprint): (
            _,
            bool,
            usize,
            Option<Vec<u8>>,
        ) = self
            .query
            .0
            .connection
            .query_row(
                "SELECT generation,deleted,bytes,
              CASE WHEN length(fingerprint)=32 THEN fingerprint END
             FROM entity_versions
             WHERE namespace=?1 AND owner=?2 AND k=?3 AND generation<=?4
             ORDER BY generation DESC LIMIT 1",
                params![namespace, owner, key, self.generation],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .optional()
            .map_err(sql)?
            .ok_or(HistoryError::MissingSource)?;
        if deleted {
            return Err(HistoryError::SourceDeleted);
        }
        if bytes > budget {
            return Err(HistoryError::BudgetExceeded);
        }
        let fingerprint = fingerprint.ok_or(HistoryError::StorageCorrupt)?;
        Ok(Version {
            generation,
            bytes,
            fingerprint,
        })
    }

    fn chunks(
        &self,
        namespace: &str,
        owner: &str,
        key: &str,
        version: &Version,
    ) -> HistoryResult<Vec<u8>> {
        let mut statement = self
            .query
            .0
            .connection
            .prepare(
                "SELECT ordinal, CASE WHEN length(body)<=?5 THEN body END
             FROM entity_version_chunks
             WHERE namespace=?1 AND owner=?2 AND k=?3 AND generation=?4
             ORDER BY ordinal",
            )
            .map_err(sql)?;
        let mut rows = statement
            .query(params![
                namespace,
                owner,
                key,
                version.generation,
                CHUNK_BYTES
            ])
            .map_err(sql)?;
        let mut bytes = Vec::with_capacity(version.bytes);
        for ordinal in 0..version.bytes.div_ceil(CHUNK_BYTES) {
            let row = rows
                .next()
                .map_err(sql)?
                .ok_or(HistoryError::StorageCorrupt)?;
            let chunk = row
                .get_ref(1)
                .and_then(|body| body.as_blob().map_err(Into::into))
                .map_err(sql)?;
            let remaining = version.bytes - bytes.len();
            if row.get::<_, usize>(0).map_err(sql)? != ordinal
                || chunk.len() != remaining.min(CHUNK_BYTES)
            {
                return Err(HistoryError::StorageCorrupt);
            }
            bytes.extend_from_slice(chunk);
        }
        if rows.next().map_err(sql)?.is_some()
            || Sha256::digest(&bytes)[..] != version.fingerprint[..]
        {
            return Err(HistoryError::StorageCorrupt);
        }
        Ok(bytes)
    }
}

struct Version {
    generation: u64,
    bytes: usize,
    fingerprint: Vec<u8>,
}

#[cfg(test)]
mod tests;
