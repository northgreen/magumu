//! Tail-only message writes on the existing entity and history transaction.
use super::{SESSION_MESSAGES, Writer};
use crate::{Id, Message, Result, Snapshot};
use rusqlite::params;
use std::collections::{BTreeMap, BTreeSet};

use crate::journal::{
    entities::{EntityJournal, RunPayloadResidency, fields::run_payloads, io},
    history::snapshot,
};

impl EntityJournal {
    /// Commit full metadata and message tails at confirmed absolute offsets.
    /// Omitted bases mean zero; source ledger ordinals stay absolute.
    #[cfg(test)]
    pub(in crate::journal) fn commit_incremental(
        &mut self,
        snapshot: &Snapshot,
        message_bases: &BTreeMap<Id, usize>,
    ) -> Result<()> {
        self.commit_incremental_retaining(
            snapshot,
            message_bases,
            &BTreeSet::new(),
        )
    }

    /// Retain these durable, inactive sessions without loading their payloads.
    /// The set applies to this checkpoint only: omitted sessions outside it
    /// are deleted from the current entity root.
    #[cfg(test)]
    pub(in crate::journal) fn commit_incremental_retaining(
        &mut self,
        snapshot: &Snapshot,
        message_bases: &BTreeMap<Id, usize>,
        retained_sessions: &BTreeSet<Id>,
    ) -> Result<()> {
        self.commit_retaining(snapshot, Some(message_bases), retained_sessions)
    }

    /// Retain unloaded sessions even when a loaded session needs backfill.
    #[cfg(test)]
    pub(in crate::journal) fn commit_retaining(
        &mut self,
        snapshot: &Snapshot,
        message_bases: Option<&BTreeMap<Id, usize>>,
        retained_sessions: &BTreeSet<Id>,
    ) -> Result<()> {
        self.commit_retaining_entities(
            snapshot,
            message_bases,
            retained_sessions,
            &BTreeSet::new(),
        )
    }

    /// Commit a partial root, preserving these unloaded durable members.
    /// `None` writes full message bodies. `Some` writes absolute message tails.
    /// Retained Runs apply to this checkpoint only. Callers keep active and
    /// authorization-pinned Runs loaded when computing the new root.
    /// `run_sessions` remains an independently written root map.
    #[cfg(test)]
    pub(in crate::journal) fn commit_retaining_entities(
        &mut self,
        snapshot: &Snapshot,
        message_bases: Option<&BTreeMap<Id, usize>>,
        retained_sessions: &BTreeSet<Id>,
        retained_runs: &BTreeSet<Id>,
    ) -> Result<()> {
        self.commit_checkpoint(
            snapshot,
            message_bases,
            retained_sessions,
            retained_runs,
            &RunPayloadResidency::default(),
        )
    }

    /// Commit message tails or bodies together with the retained entities.
    pub(in crate::journal) fn commit_checkpoint(
        &mut self,
        snapshot: &Snapshot,
        message_bases: Option<&BTreeMap<Id, usize>>,
        retained_sessions: &BTreeSet<Id>,
        retained_runs: &BTreeSet<Id>,
        run_payloads: &RunPayloadResidency,
    ) -> Result<()> {
        let chunk_bytes = self.history.chunk_bytes;
        let metadata_bytes = self.history.metadata_bytes;
        let transaction = self.history.connection.transaction().map_err(io)?;
        let mut writer = Writer::new(&transaction)?;
        for id in retained_sessions {
            if snapshot.sessions.contains_key(id) {
                return Err(io(format_args!(
                    "session {id} is both written and retained"
                )));
            }
            writer.retain_session(*id)?;
        }
        for id in retained_runs {
            if snapshot.runs.contains_key(id) {
                return Err(io(format_args!(
                    "Run {id} is both written and retained"
                )));
            }
            writer.retain_run(*id)?;
        }
        run_payloads::write(
            &transaction,
            &mut writer,
            snapshot,
            message_bases,
            run_payloads,
        )?;
        match message_bases {
            Some(bases) => snapshot::synchronize_incremental(
                &transaction,
                snapshot,
                bases,
                chunk_bytes,
                metadata_bytes,
            ),
            None => snapshot::synchronize(
                &transaction,
                snapshot,
                chunk_bytes,
                metadata_bytes,
            ),
        }
        .map_err(io)?;
        writer.finish(snapshot.sequence, snapshot.next_id)?;
        transaction.commit().map_err(io)
    }
}

impl Writer<'_> {
    fn retain_run(&self, id: Id) -> Result<()> {
        let inserted = self
            .connection
            .execute(
                "INSERT INTO retained_runs
                 SELECT k FROM entities WHERE namespace='runs' AND owner=''
                   AND k=?1",
                [id.to_string()],
            )
            .map_err(io)?;
        if inserted == 0 {
            return Err(io(format_args!("retained Run {id} is not durable")));
        }
        Ok(())
    }

    fn retain_session(&self, id: Id) -> Result<()> {
        let inserted = self
            .connection
            .execute(
                "INSERT INTO retained_sessions
             SELECT k FROM entities WHERE namespace='sessions' AND owner=''
              AND k=?1",
                [id.to_string()],
            )
            .map_err(io)?;
        if inserted == 0 {
            return Err(io(format_args!(
                "retained session {id} is not durable"
            )));
        }
        Ok(())
    }

    pub(in crate::journal::entities) fn append_message_tail(
        &mut self,
        owner: &str,
        base: usize,
        tail: &[Message],
    ) -> Result<()> {
        let end = base.checked_add(tail.len()).ok_or_else(|| {
            io(format_args!("session {owner} message ordinal overflow"))
        })?;
        self.retain_message_prefix(owner, base)?;
        self.write_messages(owner, base..end, tail)
    }

    fn retain_message_prefix(&self, owner: &str, base: usize) -> Result<()> {
        // Keep a single range per session rather than copying every prior key.
        let end_key = format!("{base:020}");
        let (retained, last): (usize, Option<String>) = self
            .connection
            .query_row(
                "SELECT count(*),max(k) FROM entities
                 WHERE namespace=?1 AND owner=?2",
                params![SESSION_MESSAGES, owner],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .map_err(io)?;
        if retained != base || last.is_some_and(|key| key >= end_key) {
            return Err(io(format_args!(
                "session {owner} message base {base} conflicts with durable \
                 entity keys (count {retained})"
            )));
        }
        self.connection
            .execute(
                "INSERT INTO retained_message_prefix VALUES(?1,?2)",
                params![owner, end_key],
            )
            .map_err(io)?;
        Ok(())
    }
}
