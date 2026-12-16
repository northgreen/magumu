//! 启动先解析会话成员目录，完整恢复继续保留历史查找语义。
use super::{Reader, io, nested};
use crate::{Id, Result, Session, Snapshot};
use rusqlite::Connection;
use std::collections::BTreeSet;

struct SessionMember {
    owner: String,
    map_id: Id,
    stored_id: Id,
}

struct Inventory {
    members: Vec<SessionMember>,
    without_explicit_reference: usize,
}

fn inventory(reader: &Reader<'_>, snapshot: &Snapshot) -> Result<Inventory> {
    let referenced = explicit_references(snapshot);
    let mut members = Vec::new();
    let mut without_explicit_reference = 0;
    reader.each("sessions", "", |owner| {
        let map_id = serde_json::from_str(owner).map_err(io)?;
        let stored_id = reader.value("sessions", "", owner)?;
        without_explicit_reference +=
            usize::from(!referenced.contains(&map_id));
        members.push(SessionMember {
            owner: owner.to_owned(),
            map_id,
            stored_id,
        });
        Ok(())
    })?;
    Ok(Inventory {
        members,
        without_explicit_reference,
    })
}

pub(super) fn explicit_references(snapshot: &Snapshot) -> BTreeSet<Id> {
    snapshot
        .agents
        .values()
        .chain(snapshot.retired_agents.values())
        .map(|agent| agent.session)
        .chain(snapshot.run_sessions.values().copied())
        .chain(snapshot.turns.values().map(|turn| turn.session))
        .chain(snapshot.interjections.iter().map(|item| item.session))
        .chain(
            snapshot
                .collaboration
                .origins
                .iter()
                .map(|item| item.session),
        )
        .chain(snapshot.collaboration.messages.iter().flat_map(|message| {
            message.deliveries.iter().map(|delivery| delivery.session)
        }))
        .chain(snapshot.subagents.values().flat_map(|domain| {
            [Some(domain.agent.session), domain.owner_session]
                .into_iter()
                .flatten()
        }))
        .collect()
}

pub(super) fn restore_sessions(
    reader: &Reader<'_>,
    snapshot: &mut Snapshot,
    selected: Option<&BTreeSet<Id>>,
) -> Result<BTreeSet<Id>> {
    let inventory = inventory(reader, snapshot)?;
    tracing::debug!(
        event = "journal_startup_session_inventory",
        sequence = snapshot.sequence,
        sessions = inventory.members.len(),
        without_explicit_reference = inventory.without_explicit_reference,
    );
    let mut retained = BTreeSet::new();
    for member in inventory.members {
        if selected.is_some_and(|ids| !ids.contains(&member.map_id))
            && !needs_archive_backfill(reader, &member)?
        {
            retained.insert(member.map_id);
            continue;
        }
        let session = nested::read_session_with_id(
            reader,
            &member.owner,
            member.stored_id,
        )?;
        snapshot.sessions.insert(member.map_id, session);
    }
    tracing::debug!(
        event = "journal_startup_sessions_restored",
        sequence = snapshot.sequence,
        loaded_sessions = snapshot.sessions.len(),
        retained_sessions = retained.len(),
    );
    Ok(retained)
}

/// Older SQLite migrations could publish the entity root before archival.
fn needs_archive_backfill(
    reader: &Reader<'_>,
    member: &SessionMember,
) -> Result<bool> {
    let project: crate::ProjectIdentity =
        reader.value("recovery", &member.owner, "project")?;
    if project.id.is_empty() {
        return Ok(false);
    }
    let mut entity_count = 0u64;
    reader.each("session.messages", &member.owner, |key| {
        if key != format!("{entity_count:020}") {
            return Err(io("non-contiguous entity list ordinals"));
        }
        entity_count += 1;
        Ok(())
    })?;
    if entity_count == 0 {
        return Ok(false);
    }
    Ok(crate::journal::archive_prefix_len(
        reader.0,
        &project.id,
        member.stored_id,
    )? != entity_count)
}

pub(in crate::journal::entities) fn load_session(
    connection: &Connection,
    id: Id,
) -> Result<Session> {
    let transaction = connection.unchecked_transaction().map_err(io)?;
    let session = nested::read_session(&Reader(&transaction), &id.to_string())?;
    transaction.commit().map_err(io)?;
    Ok(session)
}

#[cfg(test)]
mod tests;
