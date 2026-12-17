//! append 与恢复共用显式的强类型 Snapshot 字段映射。
mod nested;
#[path = "run_payloads.rs"]
pub(super) mod run_payloads;
mod runs;
pub(super) use runs::{load_run, load_run_metadata, restore_selected_runs};
pub(super) mod startup;
use super::{
    io,
    store::{Reader, Writer},
};
use crate::{Id, Result, Snapshot};
use rusqlite::{Connection, OptionalExtension};
use std::collections::{BTreeMap, BTreeSet};

// Map 键采用 JSON 标量编码；List 键采用宽 20 的补零十进制 ordinal。
// 根标量位于 snapshot namespace，键为 Rust 字段名。
macro_rules! members {
    ($field:ident) => {
        $field!(map, agent_lifecycle);
        $field!(map, workspace_failures);
        $field!(map, workspace_recoveries);
        $field!(map, retired_agents);
        $field!(map, created_agents);
        $field!(map, task_metadata);
        $field!(map, internal_executions);
        $field!(map, turns);
        $field!(map, agent_thinking);
        $field!(map, run_sessions);
        $field!(map, subagents);
        $field!(map, resources);
        $field!(map, agents);
        $field!(map, tasks);
        $field!(map, interactions);
        $field!(map, roles);
        $field!(map, model_selections);
        $field!(map, model_metadata);
        $field!(list, dedicated_roles);
        $field!(list, supervisors);
        $field!(list, interjections);
        $field!(list, capability_grants);
        $field!(list, mail);
        $field!(list, tools);
        $field!(list, notices);
        $field!(list, catalog);
        $field!(list, lua_tools);
        $field!(scalar, thinking);
        $field!(scalar, approval);
        $field!(scalar, default_model);
        $field!(scalar, default_model_source);
    };
}
macro_rules! collaboration {
    ($field:ident) => {
        $field!(routes);
        $field!(tasks);
        $field!(groups);
        $field!(messages);
        $field!(origins);
    };
}

pub(super) fn write(
    writer: &mut Writer<'_>,
    snapshot: &Snapshot,
) -> Result<()> {
    write_with_message_bases(writer, snapshot, None)
}

pub(super) fn write_with_message_bases(
    writer: &mut Writer<'_>,
    snapshot: &Snapshot,
    message_bases: Option<&BTreeMap<Id, usize>>,
) -> Result<()> {
    write_with_runs(writer, snapshot, message_bases, |writer, _, owner, run| {
        writer.put("runs", "", owner, &run.id)?;
        nested::write_run(writer, owner, run)
    })
}

fn write_with_runs(
    writer: &mut Writer<'_>,
    snapshot: &Snapshot,
    message_bases: Option<&BTreeMap<Id, usize>>,
    mut write_run: impl FnMut(&mut Writer<'_>, Id, &str, &crate::Run) -> Result<()>,
) -> Result<()> {
    macro_rules! field {
        (map, $name:ident) => {
            writer.map(stringify!($name), &snapshot.$name)?;
        };
        (list, $name:ident) => {
            writer.list(stringify!($name), "", &snapshot.$name)?;
        };
        (scalar, $name:ident) => {
            writer.put("snapshot", "", stringify!($name), &snapshot.$name)?;
        };
    }
    members!(field);
    macro_rules! group {
        ($name:ident) => {
            writer.list(
                concat!("collaboration.", stringify!($name)),
                "",
                &snapshot.collaboration.$name,
            )?;
        };
    }
    collaboration!(group);
    for (key, session) in &snapshot.sessions {
        let owner = key.to_string();
        writer.put("sessions", "", &owner, &session.id)?;
        let message_base = message_bases
            .map(|bases| bases.get(key).copied().unwrap_or_default());
        nested::write_session(writer, &owner, session, message_base)?;
    }
    for (key, run) in &snapshot.runs {
        let owner = key.to_string();
        write_run(writer, *key, &owner, run)?;
    }
    writer.index(snapshot)
}

pub(super) fn restore(connection: &Connection) -> Result<Snapshot> {
    restore_with(connection, |reader, snapshot| {
        runs::restore_all(reader, snapshot)?;
        restore_sessions(reader, snapshot)
    })
}

pub(super) fn restore_startup(connection: &Connection) -> Result<Snapshot> {
    restore_startup_with_selection(connection, |_| None)
        .map(|(snapshot, _)| snapshot)
}

/// Resolve the hot session set from the same root used to read its bodies.
pub(super) fn restore_referenced_sessions(
    connection: &Connection,
) -> Result<(Snapshot, BTreeSet<Id>)> {
    restore_startup_with_selection(connection, |snapshot| {
        Some(startup::explicit_references(snapshot))
    })
}

pub(super) fn restore_referenced_with_retired_runs(
    connection: &Connection,
) -> Result<(Snapshot, BTreeSet<Id>, run_payloads::RunPayloadResidency)> {
    let transaction = connection.unchecked_transaction().map_err(io)?;
    let mut residency = run_payloads::RunPayloadResidency::default();
    let mut retained = BTreeSet::new();
    let snapshot = restore_with(&transaction, |reader, snapshot| {
        run_payloads::restore_retired_runs(reader, snapshot, &mut residency)?;
        let selected = startup::explicit_references(snapshot);
        retained =
            startup::restore_sessions(reader, snapshot, Some(&selected))?;
        Ok(())
    })?;
    transaction.commit().map_err(io)?;
    Ok((snapshot, retained, residency))
}

pub(super) fn restore_startup_with_selection(
    connection: &Connection,
    select: impl FnOnce(&Snapshot) -> Option<BTreeSet<Id>>,
) -> Result<(Snapshot, BTreeSet<Id>)> {
    let transaction = connection.unchecked_transaction().map_err(io)?;
    let mut retained = BTreeSet::new();
    let snapshot = restore_with(&transaction, |reader, snapshot| {
        runs::restore_all(reader, snapshot)?;
        let selected = select(snapshot);
        retained =
            startup::restore_sessions(reader, snapshot, selected.as_ref())?;
        Ok(())
    })?;
    transaction.commit().map_err(io)?;
    Ok((snapshot, retained))
}

fn restore_with(
    connection: &Connection,
    restore_members: impl FnOnce(&Reader<'_>, &mut Snapshot) -> Result<()>,
) -> Result<Snapshot> {
    let head: Option<(Vec<u8>, Vec<u8>)> = connection
        .query_row(
            "SELECT seq,next_id FROM entity_head WHERE singleton=1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(io)?;
    let Some((sequence, next_id)) = head else {
        let count: u64 = connection
            .query_row("SELECT count(*) FROM entities", [], |row| row.get(0))
            .map_err(io)?;
        if count != 0 {
            return Err(io("entities exist without a root head"));
        }
        return Ok(Snapshot::default());
    };
    let reader = Reader(connection);
    let mut snapshot = Snapshot {
        sequence: number(&sequence)?,
        next_id: number(&next_id)?,
        ..Snapshot::default()
    };
    macro_rules! field {
        (map, $name:ident) => {
            snapshot.$name = reader.map(stringify!($name))?;
        };
        (list, $name:ident) => {
            snapshot.$name = reader.list(stringify!($name), "")?;
        };
        (scalar, $name:ident) => {
            snapshot.$name = reader.value("snapshot", "", stringify!($name))?;
        };
    }
    members!(field);
    macro_rules! group {
        ($name:ident) => {
            snapshot.collaboration.$name = reader
                .list(concat!("collaboration.", stringify!($name)), "")?;
        };
    }
    collaboration!(group);
    restore_members(&reader, &mut snapshot)?;
    Ok(snapshot)
}

fn restore_sessions(
    reader: &Reader<'_>,
    snapshot: &mut Snapshot,
) -> Result<()> {
    reader.each("sessions", "", |owner| {
        snapshot.sessions.insert(
            serde_json::from_str(owner).map_err(io)?,
            nested::read_session(reader, owner)?,
        );
        Ok(())
    })
}

fn number(bytes: &[u8]) -> Result<u64> {
    Ok(u64::from_be_bytes(
        bytes
            .try_into()
            .map_err(|_| io("invalid root high-water encoding"))?,
    ))
}
