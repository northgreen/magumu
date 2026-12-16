use super::*;

pub(in crate::journal) const VERSION: i64 = 4;
const ADD_STRUCTURE: &str = "ALTER TABLE messages ADD COLUMN structure BLOB";
const ADD_OFFSETS: &str =
    "ALTER TABLE chunks ADD COLUMN byte_offset INTEGER NOT NULL DEFAULT 0";

pub(super) fn initialize(
    connection: &Connection,
    cache_kib: usize,
) -> HistoryResult<Vec<u8>> {
    // 先检查版本，未知库保持原样。
    let version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(sql_error)?;
    if !matches!(version, 0..=VERSION) {
        return Err(HistoryError::UnsupportedStorageVersion(version));
    }
    if version == 0 {
        let tables: i64 = connection
            .query_row(
                "SELECT count(*) FROM sqlite_master
             WHERE type='table' AND name NOT LIKE 'sqlite_%'",
                [],
                |row| row.get(0),
            )
            .map_err(sql_error)?;
        if tables != 0 {
            return Err(HistoryError::UnsupportedStorageVersion(0));
        }
    }
    if version != 0 {
        validate_schema(connection)?;
    }
    configure_durability(connection)?;
    connection
        .pragma_update(None, "mmap_size", 0)
        .map_err(sql_error)?;
    connection
        .pragma_update(None, "cache_size", -(cache_kib as i64))
        .map_err(sql_error)?;
    connection
        .pragma_update(None, "temp_store", "FILE")
        .map_err(sql_error)?;
    connection
        .pragma_update(None, "foreign_keys", true)
        .map_err(sql_error)?;
    if version == 0 {
        create(connection)?;
    }
    if version < VERSION {
        upgrade(connection, version.max(1))?;
    }
    connection
        .query_row(
            "SELECT substr(identity,1,32) FROM history_identity
            WHERE length(identity)=32 LIMIT 1",
            [],
            |row| row.get(0),
        )
        .map_err(sql_error)
}

fn configure_durability(connection: &Connection) -> HistoryResult<()> {
    let mode: String = connection
        .query_row("PRAGMA journal_mode=WAL", [], |row| row.get(0))
        .map_err(sql_error)?;
    if !mode.eq_ignore_ascii_case("wal") {
        return Err(HistoryError::Io(format!(
            "history requires file-backed WAL; SQLite returned {mode}"
        )));
    }
    connection
        .pragma_update(None, "synchronous", "FULL")
        .map_err(sql_error)?;
    let synchronous: i64 = connection
        .pragma_query_value(None, "synchronous", |row| row.get(0))
        .map_err(sql_error)?;
    if synchronous != 2 {
        return Err(HistoryError::Io(format!(
            "history requires synchronous=FULL; SQLite returned {synchronous}"
        )));
    }
    Ok(())
}

pub(in crate::journal) fn validate_schema(
    connection: &Connection,
) -> HistoryResult<()> {
    // 由同一 SQLite 引擎生成标准结构，比较字段及键的语义信息。
    // 自动索引名称、SQL 空白和引号格式均由引擎自行解释。
    let expected = Connection::open_in_memory().map_err(sql_error)?;
    create(&expected)?;
    let version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(sql_error)?;
    if version >= 2 {
        expected.execute_batch(ADD_OFFSETS).map_err(sql_error)?;
    }
    if version >= 4 {
        expected.execute_batch(ADD_STRUCTURE).map_err(sql_error)?;
    }
    validate_tables(
        connection,
        &expected,
        &[
            "history_identity",
            "commits",
            "messages",
            "tombstones",
            "chunks",
        ],
    )
}

pub(in crate::journal) fn validate_tables(
    connection: &Connection,
    expected: &Connection,
    tables: &[&str],
) -> HistoryResult<()> {
    for &table in tables {
        let is_table: bool = connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_schema
             WHERE type='table' AND name=?1)",
                [table],
                |row| row.get(0),
            )
            .map_err(sql_error)?;
        if !is_table
            || columns(connection, table)? != columns(expected, table)?
            || collations(connection, table)? != collations(expected, table)?
            || unique_keys(connection, table)? != unique_keys(expected, table)?
            || foreign_keys(connection, table)?
                != foreign_keys(expected, table)?
        {
            return Err(HistoryError::StorageCorrupt);
        }
    }
    Ok(())
}

type Column = (String, String, i64, i64, i64);

type ForeignColumn =
    (i64, String, String, Option<String>, String, String, String);

fn foreign_keys(
    connection: &Connection,
    table: &str,
) -> HistoryResult<Vec<Vec<ForeignColumn>>> {
    let mut statement = connection
        .prepare(
            "SELECT id,seq,substr(\"table\",1,128),substr(\"from\",1,128),
         substr(\"to\",1,128),on_update,on_delete,\"match\"
         FROM pragma_foreign_key_list(?1) ORDER BY id,seq LIMIT 65",
        )
        .map_err(sql_error)?;
    let mut rows = statement.query([table]).map_err(sql_error)?;
    let mut groups = std::collections::BTreeMap::<i64, Vec<_>>::new();
    while let Some(row) = rows.next().map_err(sql_error)? {
        let id: i64 = row.get(0).map_err(sql_error)?;
        groups.entry(id).or_default().push((
            row.get(1).map_err(sql_error)?,
            row.get(2).map_err(sql_error)?,
            row.get(3).map_err(sql_error)?,
            row.get(4).map_err(sql_error)?,
            row.get(5).map_err(sql_error)?,
            row.get(6).map_err(sql_error)?,
            row.get(7).map_err(sql_error)?,
        ));
    }
    // 外键声明顺序可变化，复合键内部列顺序与级联动作保持一致。
    let mut result: Vec<_> = groups.into_values().collect();
    result.sort();
    Ok(result)
}

fn collations(
    connection: &Connection,
    table: &str,
) -> HistoryResult<Vec<String>> {
    use std::ffi::{CStr, CString};
    let table =
        CString::new(table).map_err(|_| HistoryError::StorageCorrupt)?;
    let columns = columns(connection, table.to_str().unwrap())?;
    let mut result = Vec::with_capacity(columns.len());
    for (name, ..) in columns {
        let name =
            CString::new(name).map_err(|_| HistoryError::StorageCorrupt)?;
        let mut collation = std::ptr::null();
        // 连接在此同步调用期间保持存活，参数均为NUL结尾字符串；
        // 返回指针在下一次schema修改前有效，此处立即复制其内容。
        let status = unsafe {
            rusqlite::ffi::sqlite3_table_column_metadata(
                connection.handle(),
                std::ptr::null(),
                table.as_ptr(),
                name.as_ptr(),
                std::ptr::null_mut(),
                &mut collation,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        if status != rusqlite::ffi::SQLITE_OK || collation.is_null() {
            return Err(HistoryError::StorageCorrupt);
        }
        // 上述成功返回保证collation为SQLite持有的有效C字符串。
        let text = unsafe { CStr::from_ptr(collation) };
        result.push(
            text.to_str()
                .map_err(|_| HistoryError::StorageCorrupt)?
                .to_ascii_uppercase(),
        );
    }
    Ok(result)
}

fn columns(connection: &Connection, table: &str) -> HistoryResult<Vec<Column>> {
    // 固定数量和字段长度也约束损坏 schema 的读取量。
    let mut statement = connection
        .prepare(
            "SELECT substr(name,1,128),upper(substr(type,1,128)),
           \"notnull\",pk,hidden FROM pragma_table_xinfo(?1)
         ORDER BY cid LIMIT 16",
        )
        .map_err(sql_error)?;
    statement
        .query_map([table], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
            ))
        })
        .map_err(sql_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(sql_error)
}

type IndexColumn = (Option<String>, bool, String);

fn unique_keys(
    connection: &Connection,
    table: &str,
) -> HistoryResult<Vec<Vec<IndexColumn>>> {
    let mut statement = connection
        .prepare(
            "SELECT seq FROM pragma_index_list(?1)
         WHERE \"unique\"=1 AND partial=0 LIMIT 8",
        )
        .map_err(sql_error)?;
    let indexes = statement
        .query_map([table], |row| row.get::<_, i64>(0))
        .map_err(sql_error)?;
    let mut keys = Vec::new();
    for index in indexes {
        keys.push(index_columns(connection, table, index.map_err(sql_error)?)?);
    }
    keys.sort();
    Ok(keys)
}

fn index_columns(
    connection: &Connection,
    table: &str,
    index: i64,
) -> HistoryResult<Vec<IndexColumn>> {
    let mut statement = connection
        .prepare(
            "SELECT substr(x.name,1,128),x.desc,upper(substr(x.coll,1,128))
         FROM pragma_index_list(?1) i, pragma_index_xinfo(i.name) x
         WHERE i.seq=?2 AND x.key=1 ORDER BY x.seqno LIMIT 16",
        )
        .map_err(sql_error)?;
    statement
        .query_map(params![table, index], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })
        .map_err(sql_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(sql_error)
}

fn upgrade(connection: &Connection, version: i64) -> HistoryResult<()> {
    let tx = rusqlite::Transaction::new_unchecked(
        connection,
        rusqlite::TransactionBehavior::Immediate,
    )
    .map_err(sql_error)?;
    if version < 3 {
        upgrade_offsets(&tx, version)?;
    }
    tx.execute_batch(ADD_STRUCTURE).map_err(sql_error)?;
    tx.pragma_update(None, "user_version", VERSION)
        .map_err(sql_error)?;
    tx.commit().map_err(sql_error)
}

fn upgrade_offsets(tx: &Connection, version: i64) -> HistoryResult<()> {
    if version == 1 {
        tx.execute_batch(ADD_OFFSETS).map_err(sql_error)?;
    }
    tx.execute(
        "WITH offsets AS MATERIALIZED (
           SELECT project,session,message,field,chunk,
             coalesce(sum(length(data)) OVER (
               PARTITION BY project,session,message,field ORDER BY chunk
               ROWS BETWEEN UNBOUNDED PRECEDING AND 1 PRECEDING), 0) AS offset
           FROM chunks WHERE field=0 OR ?1
         )
         UPDATE chunks SET byte_offset=offsets.offset
         FROM offsets WHERE
           (chunks.project,chunks.session,chunks.message,chunks.field,chunks.chunk)
           = (offsets.project,offsets.session,offsets.message,offsets.field,offsets.chunk)
           AND chunks.byte_offset<>offsets.offset",
        [version == 1],
    )
    .map_err(sql_error)?;
    Ok(())
}

fn create(connection: &Connection) -> HistoryResult<()> {
    connection
        .execute_batch(
            "BEGIN IMMEDIATE;
         CREATE TABLE history_identity(identity BLOB NOT NULL);
         INSERT INTO history_identity VALUES(randomblob(32));
         CREATE TABLE commits(
           seq INTEGER PRIMARY KEY AUTOINCREMENT,
           txid TEXT NOT NULL UNIQUE,
           fingerprint BLOB NOT NULL,
           project TEXT NOT NULL,
           session BLOB NOT NULL CHECK(length(session)=8));
         CREATE TABLE messages(
           project TEXT NOT NULL, session BLOB NOT NULL,
           message BLOB NOT NULL CHECK(length(message)=8),
           ordinal BLOB NOT NULL CHECK(length(ordinal)=8),
           version BLOB NOT NULL CHECK(length(version)=8),
           created INTEGER NOT NULL REFERENCES commits(seq),
           source BLOB NOT NULL,
           PRIMARY KEY(project,session,message),
           UNIQUE(project,session,ordinal));
         CREATE TABLE tombstones(
           project TEXT NOT NULL, session BLOB NOT NULL,
           message BLOB NOT NULL, version BLOB NOT NULL,
           deleted INTEGER NOT NULL REFERENCES commits(seq),
           PRIMARY KEY(project,session,message),
           FOREIGN KEY(project,session,message)
             REFERENCES messages(project,session,message));
         CREATE TABLE chunks(
           project TEXT NOT NULL, session BLOB NOT NULL,
           message BLOB NOT NULL, field INTEGER NOT NULL,
           chunk INTEGER NOT NULL, data BLOB NOT NULL,
           ends INTEGER NOT NULL,
           PRIMARY KEY(project,session,message,field,chunk),
           FOREIGN KEY(project,session,message)
             REFERENCES messages(project,session,message));
         PRAGMA user_version=1;
         COMMIT;",
        )
        .map_err(sql_error)
}
