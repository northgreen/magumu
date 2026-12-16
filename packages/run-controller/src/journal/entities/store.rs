//! 事务内的当前成员目录与实体行替换。
use super::{codec, io, run_locator};
use crate::{Message, Result};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Serialize, de::DeserializeOwned};
use std::{collections::BTreeMap, io::Write};

#[path = "active.rs"]
pub(in crate::journal) mod active;
#[path = "incremental.rs"]
mod incremental;

pub(super) const SESSION_MESSAGES: &str = "session.messages";

pub(super) struct Writer<'a> {
    connection: &'a Connection,
    changed: usize,
}
impl<'a> Writer<'a> {
    pub(super) fn new(connection: &'a Connection) -> Result<Self> {
        connection.execute("DELETE FROM seen", []).map_err(io)?;
        connection
            .execute("DELETE FROM retained_message_prefix", [])
            .map_err(io)?;
        connection
            .execute("DELETE FROM retained_sessions", [])
            .map_err(io)?;
        connection
            .execute("DELETE FROM retained_runs", [])
            .map_err(io)?;
        connection
            .execute("DELETE FROM entity_dirty", [])
            .map_err(io)?;
        connection
            .execute("DELETE FROM seen_keys", [])
            .map_err(io)?;
        Ok(Self {
            connection,
            changed: 0,
        })
    }
    pub(super) fn put<T: Serialize + ?Sized>(
        &mut self,
        namespace: &str,
        owner: &str,
        key: &str,
        value: &T,
    ) -> Result<()> {
        self.seen(namespace, owner, key)?;
        let fingerprint = codec::fingerprint(value)?;
        let old: Option<(Vec<u8>, u64)> = self
            .connection
            .query_row(
                "SELECT fingerprint,bytes FROM entities
             WHERE namespace=?1 AND owner=?2 AND k=?3",
                params![namespace, owner, key],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(io)?;
        if old.as_ref() == Some(&fingerprint) {
            return Ok(());
        }
        self.replace(namespace, owner, key, &fingerprint)?;
        let mut writer =
            codec::ChunkWriter::new(self.connection, namespace, owner, key);
        serde_json::to_writer(&mut writer, value).map_err(io)?;
        writer.flush().map_err(io)
    }
    fn seen(&self, namespace: &str, owner: &str, key: &str) -> Result<()> {
        self.connection
            .execute(
                "INSERT INTO seen VALUES(?1,?2,?3)",
                params![namespace, owner, key],
            )
            .map_err(io)?;
        Ok(())
    }
    fn replace(
        &mut self,
        namespace: &str,
        owner: &str,
        key: &str,
        fingerprint: &(Vec<u8>, u64),
    ) -> Result<()> {
        self.connection
            .execute(
                "INSERT OR IGNORE INTO entity_dirty VALUES(?1,?2,?3)",
                params![namespace, owner, key],
            )
            .map_err(io)?;
        self.connection
            .execute(
                "DELETE FROM entities WHERE namespace=?1 AND owner=?2 AND k=?3",
                params![namespace, owner, key],
            )
            .map_err(io)?;
        self.connection
            .execute(
                "INSERT INTO entities VALUES(?1,?2,?3,?4,?5)",
                params![namespace, owner, key, &fingerprint.0, fingerprint.1],
            )
            .map_err(io)?;
        self.changed += 1;
        Ok(())
    }
    pub(super) fn map<K: Serialize, V: Serialize>(
        &mut self,
        namespace: &str,
        values: &BTreeMap<K, V>,
    ) -> Result<()> {
        for (key, value) in values {
            self.put(
                namespace,
                "",
                &serde_json::to_string(key).map_err(io)?,
                value,
            )?;
        }
        Ok(())
    }
    pub(super) fn list<T: Serialize>(
        &mut self,
        namespace: &str,
        owner: &str,
        values: &[T],
    ) -> Result<()> {
        for (ordinal, value) in values.iter().enumerate() {
            self.put(namespace, owner, &format!("{ordinal:020}"), value)?;
        }
        Ok(())
    }
    pub(super) fn write_messages(
        &mut self,
        owner: &str,
        ordinals: std::ops::Range<usize>,
        messages: &[Message],
    ) -> Result<()> {
        for (ordinal, message) in ordinals.zip(messages) {
            let key = format!("{ordinal:020}");
            self.put(SESSION_MESSAGES, owner, &key, message)?;
            if let Some(run) = message.run {
                run_locator::record(self.connection, owner, &key, run)?;
            }
        }
        Ok(())
    }

    pub(super) fn index(&self, snapshot: &crate::Snapshot) -> Result<()> {
        active::update(self.connection, snapshot)
    }

    pub(super) fn finish(self, sequence: u64, next_id: u64) -> Result<()> {
        super::version::mark_deleted(self.connection)?;
        let deleted = self
            .connection
            .execute(
                "DELETE FROM entities WHERE (namespace,owner,k) IN (
                   SELECT namespace,owner,k FROM unseen_entities)",
                [],
            )
            .map_err(io)?;
        let old: Option<(Vec<u8>, Vec<u8>)> = self
            .connection
            .query_row(
                "SELECT seq,next_id FROM entity_head WHERE singleton=1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(io)?;
        let head = (
            sequence.to_be_bytes().to_vec(),
            next_id.to_be_bytes().to_vec(),
        );
        if self.changed == 0 && deleted == 0 && old.as_ref() == Some(&head) {
            return Ok(());
        }
        let generation: i64 = self
            .connection
            .query_row(
                "SELECT coalesce(max(generation),0) FROM entity_head",
                [],
                |row| row.get(0),
            )
            .map_err(io)?;
        let generation = generation
            .checked_add(1)
            .ok_or_else(|| io("entity generation exhausted"))?;
        self.connection
            .execute(
                "INSERT INTO entity_head VALUES(1,?3,?1,?2)
             ON CONFLICT(singleton) DO UPDATE SET
             generation=excluded.generation,
             seq=excluded.seq,next_id=excluded.next_id",
                params![head.0, head.1, generation],
            )
            .map_err(io)?;
        super::version::capture(self.connection, generation)
    }
}

pub(super) struct Reader<'a>(pub(super) &'a Connection);
impl Reader<'_> {
    pub(super) fn value<T: DeserializeOwned>(
        &self,
        namespace: &str,
        owner: &str,
        key: &str,
    ) -> Result<T> {
        codec::read(self.0, namespace, owner, key)
    }

    pub(super) fn each(
        &self,
        namespace: &str,
        owner: &str,
        mut visit: impl FnMut(&str) -> Result<()>,
    ) -> Result<()> {
        let mut statement = self.0.prepare(
            "SELECT k FROM entities WHERE namespace=?1 AND owner=?2 ORDER BY k",
        ).map_err(io)?;
        let mut rows =
            statement.query(params![namespace, owner]).map_err(io)?;
        while let Some(row) = rows.next().map_err(io)? {
            let key: String = row.get(0).map_err(io)?;
            visit(&key)?;
        }
        Ok(())
    }
    pub(super) fn map<K: DeserializeOwned + Ord, V: DeserializeOwned>(
        &self,
        namespace: &str,
    ) -> Result<BTreeMap<K, V>> {
        let mut values = BTreeMap::new();
        self.each(namespace, "", |key| {
            values.insert(
                serde_json::from_str(key).map_err(io)?,
                self.value(namespace, "", key)?,
            );
            Ok(())
        })?;
        Ok(values)
    }
    pub(super) fn list<T: DeserializeOwned>(
        &self,
        namespace: &str,
        owner: &str,
    ) -> Result<Vec<T>> {
        let mut values = Vec::new();
        self.each(namespace, owner, |key| {
            if key != format!("{:020}", values.len()) {
                return Err(io("non-contiguous entity list ordinals"));
            }
            values.push(self.value(namespace, owner, key)?);
            Ok(())
        })?;
        Ok(values)
    }
}

/// owner 的流式迁移 parser 使用的原始 JSON 字段 sink。
/// 每个实体打开一次；传入块拼接后构成完整 JSON token 流。
pub(in crate::journal) struct EntitySink<'a> {
    writer: Writer<'a>,
    current: Option<RawEntity>,
}
struct RawEntity {
    namespace: String,
    owner: String,
    key: String,
    fingerprint: codec::Fingerprint,
    ordinal: usize,
    buffer: Vec<u8>,
}
impl<'a> EntitySink<'a> {
    pub(super) fn new(connection: &'a Connection) -> Result<Self> {
        Ok(Self {
            writer: Writer::new(connection)?,
            current: None,
        })
    }

    /// 将 JSON 对象成员唯一性留在磁盘临时表，path 标识对象位置。
    pub(in crate::journal) fn unique(
        &mut self,
        path: &str,
        key: &str,
    ) -> Result<()> {
        self.writer
            .connection
            .execute("INSERT INTO seen_keys VALUES(?1,?2)", params![path, key])
            .map_err(io)?;
        Ok(())
    }

    /// 合成小型强类型标量；大字段由 parser 经 raw 流式写入。
    pub(in crate::journal) fn put<T: Serialize + ?Sized>(
        &mut self,
        namespace: &str,
        owner: &str,
        key: &str,
        value: &T,
    ) -> Result<()> {
        if self.current.is_some() {
            return Err(io("entity already open"));
        }
        if codec::fingerprint(value)?.1 > 16 * 1024 {
            return Err(io("synthetic scalar exceeds 16 KiB"));
        }
        self.writer.put(namespace, owner, key, value)
    }
    /// 使用强类型适配器的磁盘键打开字段或集合条目。
    pub(in crate::journal) fn begin(
        &mut self,
        namespace: &str,
        owner: &str,
        key: &str,
    ) -> Result<()> {
        if self.current.is_some() {
            return Err(io("entity already open"));
        }
        self.writer.seen(namespace, owner, key)?;
        self.writer
            .replace(namespace, owner, key, &(Vec::new(), 0))?;
        self.current = Some(RawEntity {
            namespace: namespace.into(),
            owner: owner.into(),
            key: key.into(),
            fingerprint: codec::Fingerprint::default(),
            ordinal: 0,
            buffer: Vec::with_capacity(codec::CHUNK_BYTES),
        });
        Ok(())
    }
    /// 传入 JSON 字节；token 与 UTF-8 字节序列均可跨调用。
    pub(in crate::journal) fn chunk(&mut self, mut bytes: &[u8]) -> Result<()> {
        let entity =
            self.current.as_mut().ok_or_else(|| io("no open entity"))?;
        entity.fingerprint.write_all(bytes).map_err(io)?;
        while !bytes.is_empty() {
            let count =
                bytes.len().min(codec::CHUNK_BYTES - entity.buffer.len());
            entity.buffer.extend_from_slice(&bytes[..count]);
            bytes = &bytes[count..];
            if entity.buffer.len() == codec::CHUNK_BYTES {
                entity.emit(self.writer.connection)?;
            }
        }
        Ok(())
    }
    /// 迁移 parser 的原始 token 字节入口，与 chunk 使用同一流式实现。
    pub(in crate::journal) fn raw(&mut self, bytes: &[u8]) -> Result<()> {
        self.chunk(bytes)
    }
    /// 结束当前 token 流并保存其完整指纹。
    pub(in crate::journal) fn end(&mut self) -> Result<()> {
        let mut entity =
            self.current.take().ok_or_else(|| io("no open entity"))?;
        entity.emit(self.writer.connection)?;
        let length = entity.fingerprint.bytes;
        let digest = entity.fingerprint.digest();
        self.writer
            .connection
            .execute(
                "UPDATE entities SET fingerprint=?4,bytes=?5
             WHERE namespace=?1 AND owner=?2 AND k=?3",
                params![
                    entity.namespace,
                    entity.owner,
                    entity.key,
                    digest,
                    length
                ],
            )
            .map_err(io)?;
        Ok(())
    }
    pub(super) fn finish(self, sequence: u64, next_id: u64) -> Result<()> {
        if self.current.is_some() {
            return Err(io("unfinished entity"));
        }
        self.writer.finish(sequence, next_id)
    }
}
impl RawEntity {
    fn emit(&mut self, connection: &Connection) -> Result<()> {
        if self.buffer.is_empty() {
            return Ok(());
        }
        connection
            .execute(
                "INSERT INTO entity_chunks VALUES(?1,?2,?3,?4,?5)",
                params![
                    self.namespace,
                    self.owner,
                    self.key,
                    self.ordinal,
                    &self.buffer
                ],
            )
            .map_err(io)?;
        self.ordinal += 1;
        self.buffer.clear();
        Ok(())
    }
}
