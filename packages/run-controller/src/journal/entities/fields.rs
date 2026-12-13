//! append 与恢复共用显式的强类型 Snapshot 字段映射。
mod nested;
use super::{
    io,
    store::{Reader, Writer},
};
use crate::{Result, Snapshot};
use rusqlite::{Connection, OptionalExtension};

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
        nested::write_session(writer, &owner, session)?;
    }
    for (key, run) in &snapshot.runs {
        let owner = key.to_string();
        writer.put("runs", "", &owner, &run.id)?;
        nested::write_run(writer, &owner, run)?;
    }
    writer.index(snapshot)
}

pub(super) fn restore(connection: &Connection) -> Result<Snapshot> {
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
    reader.each("sessions", "", |owner| {
        snapshot.sessions.insert(
            serde_json::from_str(owner).map_err(io)?,
            nested::read_session(&reader, owner)?,
        );
        Ok(())
    })?;
    reader.each("runs", "", |owner| {
        snapshot.runs.insert(
            serde_json::from_str(owner).map_err(io)?,
            nested::read_run(&reader, owner)?,
        );
        Ok(())
    })?;
    Ok(snapshot)
}

fn number(bytes: &[u8]) -> Result<u64> {
    Ok(u64::from_be_bytes(
        bytes
            .try_into()
            .map_err(|_| io("invalid root high-water encoding"))?,
    ))
}
