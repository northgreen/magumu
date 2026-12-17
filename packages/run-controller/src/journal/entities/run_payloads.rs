//! Residency for confirmed terminal Run prompt and request entities.

use super::{Reader, Writer, io, nested};
#[cfg(test)]
use super::{restore_sessions, restore_with};
#[cfg(test)]
use crate::RequestRecord;
use crate::components::journal::session_load::RUN_EXPORT_PAYLOAD_BYTES;
use crate::journal::entities::store::active::run_active;
#[cfg(test)]
use crate::journal::entities::{EntityJournal, schema};
use crate::{Error, Id, Result, Run, RunState, Snapshot};
use rusqlite::{Connection, params};
use std::collections::BTreeMap;
#[cfg(test)]
use std::{collections::BTreeSet, path::Path};

const REQUESTS: &str = "run.requests";

/// Request counts for the header-only Runs in the accompanying snapshot.
#[derive(Default)]
pub(in crate::journal) struct RunPayloadResidency {
    request_counts: BTreeMap<Id, usize>,
}

impl RunPayloadResidency {
    pub(in crate::journal) fn is_empty(&self) -> bool {
        self.request_counts.is_empty()
    }
    pub(in crate::journal) fn request_counts(&self) -> &BTreeMap<Id, usize> {
        &self.request_counts
    }

    pub(in crate::journal) fn request_count(&self, id: Id) -> Option<usize> {
        self.request_counts.get(&id).copied()
    }
}

// The fields shared by full and header-only Run values on disk.
macro_rules! run_header {
    ($apply:ident) => {
        $apply!(
            id,
            agent,
            task,
            subject,
            lease,
            state,
            text,
            error,
            steps,
            input_tokens,
            output_tokens
        )
    };
}

#[cfg(test)]
impl EntityJournal {
    /// Restore all Run headers, leaving the selected terminal payloads on disk.
    /// The returned residency must accompany checkpoints of this snapshot.
    pub(in crate::journal) fn open_with_cold_run_payloads(
        path: &Path,
        cold: &BTreeSet<Id>,
    ) -> Result<(Self, Snapshot, RunPayloadResidency)> {
        let history = schema::open_current(path)?;
        let (snapshot, residency) = restore(&history.connection, cold)?;
        Ok((Self { history }, snapshot, residency))
    }

    /// Read the exact persisted prompt by Run membership key.
    pub(in crate::journal) fn load_run_prompt(&self, id: Id) -> Result<String> {
        read_exact(self.connection(), id, |reader, owner| {
            reader.value("run", owner, "prompt")
        })
    }

    /// Read one persisted request by its zero-based ordinal.
    pub(in crate::journal) fn load_run_request(
        &self,
        id: Id,
        ordinal: usize,
    ) -> Result<RequestRecord> {
        read_exact(self.connection(), id, |reader, owner| {
            let key = format!("{ordinal:020}");
            if !exists(reader.0, REQUESTS, owner, &key)? {
                return Err(Error::Unknown(format!(
                    "Run {id} request {ordinal}"
                )));
            }
            reader.value(REQUESTS, owner, &key)
        })
    }

    /// Commit a header-only snapshot with its confirmed prompt and requests.
    #[cfg(test)]
    pub(in crate::journal) fn commit_retaining_run_payloads(
        &mut self,
        snapshot: &Snapshot,
        message_bases: Option<&BTreeMap<Id, usize>>,
        residency: &RunPayloadResidency,
    ) -> Result<()> {
        self.commit_checkpoint(
            snapshot,
            message_bases,
            &BTreeSet::new(),
            &BTreeSet::new(),
            residency,
        )
    }
}

pub(super) fn restore_retired_runs(
    reader: &Reader<'_>,
    snapshot: &mut Snapshot,
    residency: &mut RunPayloadResidency,
) -> Result<()> {
    reader.each("runs", "", |owner| {
        let id: Id = serde_json::from_str(owner).map_err(io)?;
        let agent: Id = reader.value("run", owner, "agent")?;
        let run = if snapshot.retired_agents.contains_key(&agent)
            && !snapshot.agents.contains_key(&agent)
            && can_retain(reader, owner)?
        {
            let (header, count) = read_header(reader, owner, id)?;
            residency.request_counts.insert(id, count);
            header
        } else {
            nested::read_run(reader, owner)?
        };
        snapshot.runs.insert(id, run);
        Ok(())
    })
}

fn can_retain(reader: &Reader<'_>, owner: &str) -> Result<bool> {
    let state: RunState = reader.value("run", owner, "state")?;
    if run_active(&state) || is_pinned(reader.0, owner)? {
        return Ok(false);
    }
    reader
        .0
        .query_row(
            "SELECT NOT EXISTS(SELECT 1 FROM entities WHERE namespace='run'
            AND owner=?1 AND k='prompt' AND bytes>?2)
         AND NOT EXISTS(SELECT 1 FROM entities WHERE namespace=?3
            AND owner=?1 AND bytes>?2)",
            params![owner, RUN_EXPORT_PAYLOAD_BYTES, REQUESTS],
            |row| row.get(0),
        )
        .map_err(io)
}

#[cfg(test)]
fn restore(
    connection: &Connection,
    cold: &BTreeSet<Id>,
) -> Result<(Snapshot, RunPayloadResidency)> {
    let transaction = connection.unchecked_transaction().map_err(io)?;
    let mut residency = RunPayloadResidency::default();
    let snapshot = restore_with(&transaction, |reader, snapshot| {
        reader.each("runs", "", |owner| {
            let id: Id = serde_json::from_str(owner).map_err(io)?;
            let run = if cold.contains(&id) {
                let (header, count) = read_header(reader, owner, id)?;
                residency.request_counts.insert(id, count);
                header
            } else {
                nested::read_run(reader, owner)?
            };
            snapshot.runs.insert(id, run);
            Ok(())
        })?;
        restore_sessions(reader, snapshot)
    })?;
    if let Some(id) = cold
        .iter()
        .find(|id| residency.request_count(**id).is_none())
    {
        return Err(Error::Unknown(format!("Run {id}")));
    }
    transaction.commit().map_err(io)?;
    Ok((snapshot, residency))
}

fn read_header(
    reader: &Reader<'_>,
    owner: &str,
    id: Id,
) -> Result<(Run, usize)> {
    check_identity(reader, owner, id)?;
    macro_rules! read {
        ($($field:ident),*) => {
            Run {
                $($field: reader.value("run", owner, stringify!($field))?,)*
                tools: reader.list("run.tools", owner)?,
                prompt: String::new(),
                requests: Vec::new(),
            }
        };
    }
    let run = run_header!(read);
    check_terminal(id, &run.state)?;
    check_unpinned(reader.0, id, owner)?;
    if !exists(reader.0, "run", owner, "prompt")? {
        return Err(io(format_args!("Run {id} has no durable prompt")));
    }
    let mut count = 0;
    reader.each(REQUESTS, owner, |key| {
        if key != format!("{count:020}") {
            return Err(io(format_args!(
                "Run {id} request ordinals are invalid"
            )));
        }
        count += 1;
        Ok(())
    })?;
    Ok((run, count))
}

pub(in crate::journal::entities) fn write(
    connection: &Connection,
    writer: &mut Writer<'_>,
    snapshot: &Snapshot,
    message_bases: Option<&BTreeMap<Id, usize>>,
    residency: &RunPayloadResidency,
) -> Result<()> {
    if residency.is_empty() {
        return super::write_with_message_bases(
            writer,
            snapshot,
            message_bases,
        );
    }
    if let Some(id) = residency
        .request_counts
        .keys()
        .find(|id| !snapshot.runs.contains_key(id))
    {
        return Err(io(format_args!("retained Run {id} has no header")));
    }
    super::write_with_runs(
        writer,
        snapshot,
        message_bases,
        |writer, id, owner, run| {
            let Some(count) = residency.request_count(id) else {
                writer.put("runs", "", owner, &run.id)?;
                return nested::write_run(writer, owner, run);
            };
            retain(connection, owner, id, run, count)?;
            writer.put("runs", "", owner, &run.id)?;
            write_header(writer, owner, run)
        },
    )?;
    for &id in residency.request_counts.keys() {
        check_unpinned(connection, id, &id.to_string())?;
    }
    Ok(())
}

fn retain(
    connection: &Connection,
    owner: &str,
    id: Id,
    run: &Run,
    count: usize,
) -> Result<()> {
    if run.id != id || !run.prompt.is_empty() || !run.requests.is_empty() {
        return Err(io(format_args!(
            "Run {id} conflicts with retained payload"
        )));
    }
    check_terminal(id, &run.state)?;
    let reader = Reader(connection);
    check_identity(&reader, owner, id)?;
    check_terminal(id, &reader.value("run", owner, "state")?)?;
    check_unpinned(connection, id, owner)?;
    retain_entities(connection, owner, id, count)
}

fn write_header(writer: &mut Writer<'_>, owner: &str, run: &Run) -> Result<()> {
    macro_rules! write {
        ($($field:ident),*) => { $(
            writer.put("run", owner, stringify!($field), &run.$field)?;
        )* };
    }
    run_header!(write);
    writer.list("run.tools", owner, &run.tools)
}

fn retain_entities(
    connection: &Connection,
    owner: &str,
    id: Id,
    count: usize,
) -> Result<()> {
    let prompt = connection
        .execute(
            "INSERT INTO seen SELECT namespace,owner,k FROM entities
         WHERE namespace='run' AND owner=?1 AND k='prompt'",
            [owner],
        )
        .map_err(io)?;
    let requests = connection
        .execute(
            "INSERT INTO seen SELECT namespace,owner,k FROM entities
         WHERE namespace=?1 AND owner=?2",
            params![REQUESTS, owner],
        )
        .map_err(io)?;
    if prompt != 1 || requests != count {
        return Err(io(format_args!("Run {id} durable payload count changed")));
    }
    Ok(())
}

#[cfg(test)]
fn read_exact<T>(
    connection: &Connection,
    id: Id,
    read: impl FnOnce(&Reader<'_>, &str) -> Result<T>,
) -> Result<T> {
    let transaction = connection.unchecked_transaction().map_err(io)?;
    let reader = Reader(&transaction);
    let owner = id.to_string();
    check_identity(&reader, &owner, id)?;
    let value = read(&reader, &owner)?;
    transaction.commit().map_err(io)?;
    Ok(value)
}

fn check_identity(reader: &Reader<'_>, owner: &str, id: Id) -> Result<()> {
    if !exists(reader.0, "runs", "", owner)? {
        return Err(Error::Unknown(format!("Run {id}")));
    }
    let member: Id = reader.value("runs", "", owner)?;
    let stored: Id = reader.value("run", owner, "id")?;
    if owner != id.to_string() || member != id || stored != id {
        return Err(io(format_args!("Run {id} membership id mismatch")));
    }
    Ok(())
}

fn check_terminal(id: Id, state: &RunState) -> Result<()> {
    if run_active(state) {
        return Err(io(format_args!("Run {id} is active")));
    }
    Ok(())
}

fn check_unpinned(connection: &Connection, id: Id, owner: &str) -> Result<()> {
    if is_pinned(connection, owner)? {
        return Err(io(format_args!("Run {id} is pinned")));
    }
    Ok(())
}

fn is_pinned(connection: &Connection, owner: &str) -> Result<bool> {
    connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM entity_active
         WHERE kind='pin' AND namespace='runs' AND owner='' AND k=?1)",
            [owner],
            |row| row.get(0),
        )
        .map_err(io)
}

fn exists(
    connection: &Connection,
    namespace: &str,
    owner: &str,
    key: &str,
) -> Result<bool> {
    connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM entities
         WHERE namespace=?1 AND owner=?2 AND k=?3)",
            params![namespace, owner, key],
            |row| row.get(0),
        )
        .map_err(io)
}
