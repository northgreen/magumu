//! 旧 Run 的消息候选属于当前实体根，与显式 Run 归属分开保存。
use super::io;
use super::store::{Reader, SESSION_MESSAGES};
use crate::{Id, Result, Snapshot};
use rusqlite::{Connection, OptionalExtension, params};

pub(super) fn create(connection: &Connection) -> Result<()> {
    connection
        .execute_batch(
            "CREATE TABLE entity_message_runs(
            namespace TEXT NOT NULL CHECK(namespace='session.messages'),
            owner TEXT NOT NULL, k TEXT NOT NULL,
            run BLOB NOT NULL, session_order BLOB NOT NULL,
            PRIMARY KEY(namespace,owner,k),
            FOREIGN KEY(namespace,owner,k)
              REFERENCES entities(namespace,owner,k) ON DELETE CASCADE
          ) WITHOUT ROWID;
          CREATE INDEX entity_message_runs_lookup
            ON entity_message_runs(run,session_order);",
        )
        .map_err(io)
}

pub(super) fn record(
    connection: &Connection,
    owner: &str,
    key: &str,
    run: Id,
) -> Result<()> {
    let session_order = owner.parse::<Id>().map_err(io)?.to_be_bytes();
    connection
        .execute(
            "INSERT INTO entity_message_runs VALUES(?1,?2,?3,?4,?5)
         ON CONFLICT(namespace,owner,k) DO NOTHING",
            params![
                SESSION_MESSAGES,
                owner,
                key,
                run.to_be_bytes(),
                session_order
            ],
        )
        .map_err(io)?;
    Ok(())
}

pub(super) fn populate(
    connection: &Connection,
    snapshot: &Snapshot,
) -> Result<()> {
    for (id, session) in &snapshot.sessions {
        let owner = id.to_string();
        for (ordinal, message) in session.messages.iter().enumerate() {
            if let Some(run) = message.run {
                record(connection, &owner, &format!("{ordinal:020}"), run)?;
            }
        }
    }
    Ok(())
}

pub(in crate::journal) fn first_session(
    connection: &Connection,
    run: Id,
    include: impl Fn(Id) -> bool,
) -> Result<Option<Id>> {
    let transaction = connection.unchecked_transaction().map_err(io)?;
    let session = seek_session(&transaction, run, include)?;
    transaction.commit().map_err(io)?;
    Ok(session)
}

fn seek_session(
    connection: &Connection,
    run: Id,
    include: impl Fn(Id) -> bool,
) -> Result<Option<Id>> {
    // An empty BLOB sorts before all eight-byte session keys. Seek past
    // rejected sessions without visiting their remaining message rows.
    let mut after = Vec::new();
    let mut statement = connection
        .prepare(
            "SELECT owner,session_order FROM entity_message_runs
         WHERE run=?1 AND session_order>?2
         ORDER BY session_order LIMIT 1",
        )
        .map_err(io)?;
    loop {
        let candidate: Option<(String, Vec<u8>)> = statement
            .query_row(params![run.to_be_bytes(), after], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .optional()
            .map_err(io)?;
        let Some((owner, order)) = candidate else {
            return Ok(None);
        };
        let member: Id = owner.parse().map_err(io)?;
        if order.as_slice() != member.to_be_bytes() {
            return Err(io("legacy Run locator has an invalid session key"));
        }
        if include(member) {
            return Reader(connection).value("sessions", "", &owner).map(Some);
        }
        after = order;
    }
}

/// Find the Run for an exact persisted message without reading its body.
pub(in crate::journal) fn message_run(
    connection: &Connection,
    session: Id,
    ordinal: u64,
) -> Result<Option<Id>> {
    let bytes: Option<Vec<u8>> = connection
        .query_row(
            "SELECT run FROM entity_message_runs
             WHERE namespace=?1 AND owner=?2 AND k=?3",
            params![
                SESSION_MESSAGES,
                session.to_string(),
                format!("{ordinal:020}")
            ],
            |row| row.get(0),
        )
        .optional()
        .map_err(io)?;
    bytes
        .map(|bytes| {
            let key = bytes
                .try_into()
                .map_err(|_| io("invalid persisted Run ID"))?;
            Ok(u64::from_be_bytes(key))
        })
        .transpose()
}
