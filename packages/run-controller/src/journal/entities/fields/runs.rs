//! Explicit Run selection on one confirmed SQLite root.
use super::{Reader, io, nested, restore_sessions, restore_with};
use crate::{Error, Id, Result, Run, Snapshot, journal::RunMetadata};
use rusqlite::Connection;
use std::collections::BTreeSet;

pub(super) fn restore_all(
    reader: &Reader<'_>,
    snapshot: &mut Snapshot,
) -> Result<()> {
    reader.each("runs", "", |owner| {
        snapshot.runs.insert(
            serde_json::from_str(owner).map_err(io)?,
            nested::read_run(reader, owner)?,
        );
        Ok(())
    })
}

pub(in crate::journal::entities) fn restore_selected_runs(
    connection: &Connection,
    selected: &BTreeSet<Id>,
) -> Result<(Snapshot, BTreeSet<Id>)> {
    let transaction = connection.unchecked_transaction().map_err(io)?;
    let mut retained = BTreeSet::new();
    let snapshot = restore_with(&transaction, |reader, snapshot| {
        reader.each("runs", "", |owner| {
            let id = serde_json::from_str(owner).map_err(io)?;
            if selected.contains(&id) {
                snapshot.runs.insert(id, nested::read_run(reader, owner)?);
            } else {
                retained.insert(id);
            }
            Ok(())
        })?;
        restore_sessions(reader, snapshot)
    })?;
    if let Some(id) = selected.iter().find(|id| !snapshot.runs.contains_key(id))
    {
        return Err(unknown_run(*id));
    }
    check_required_runs(&transaction, selected)?;
    transaction.commit().map_err(io)?;
    Ok((snapshot, retained))
}

fn check_required_runs(
    connection: &Connection,
    selected: &BTreeSet<Id>,
) -> Result<()> {
    let mut statement = connection
        .prepare(
            "SELECT owner FROM entity_active
               WHERE kind='run' AND namespace='run' AND k='state'
             UNION ALL
             SELECT k FROM entity_active
               WHERE kind='pin' AND namespace='runs' AND owner=''",
        )
        .map_err(io)?;
    let mut rows = statement.query([]).map_err(io)?;
    while let Some(row) = rows.next().map_err(io)? {
        let key: String = row.get(0).map_err(io)?;
        let id: Id = serde_json::from_str(&key).map_err(io)?;
        if !selected.contains(&id) {
            return Err(io(format_args!("active or pinned Run {id} omitted")));
        }
    }
    Ok(())
}

pub(in crate::journal::entities) fn load_run(
    connection: &Connection,
    id: Id,
) -> Result<Run> {
    read_exact_run(connection, id, nested::read_run)
}

pub(in crate::journal::entities) fn load_run_metadata(
    connection: &Connection,
    id: Id,
) -> Result<RunMetadata> {
    read_exact_run(connection, id, |reader, owner| {
        Ok(RunMetadata {
            id,
            agent: reader.value("run", owner, "agent")?,
            task: reader.value("run", owner, "task")?,
        })
    })
}

fn read_exact_run<T>(
    connection: &Connection,
    id: Id,
    read: impl FnOnce(&Reader<'_>, &str) -> Result<T>,
) -> Result<T> {
    let transaction = connection.unchecked_transaction().map_err(io)?;
    let owner = id.to_string();
    let present: bool = transaction
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM entities
               WHERE namespace='runs' AND owner='' AND k=?1)",
            [&owner],
            |row| row.get(0),
        )
        .map_err(io)?;
    if !present {
        return Err(unknown_run(id));
    }
    let reader = Reader(&transaction);
    let member: Id = reader.value("runs", "", &owner)?;
    let stored: Id = reader.value("run", &owner, "id")?;
    if member != id || stored != id {
        return Err(io("Run membership id mismatch"));
    }
    let result = read(&reader, &owner)?;
    transaction.commit().map_err(io)?;
    Ok(result)
}

fn unknown_run(id: Id) -> Error {
    Error::Unknown(format!("Run {id}"))
}
