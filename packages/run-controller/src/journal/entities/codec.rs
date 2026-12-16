//! 编码缓冲按块限额；JSON token 和 UTF-8 字节序列均可跨块。
use super::io;
use crate::Result;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use std::io::{BufReader, Read, Write};

pub(super) const CHUNK_BYTES: usize = 16 * 1024;

#[derive(Default)]
pub(super) struct Fingerprint {
    hash: Sha256,
    pub(super) bytes: u64,
}
impl Write for Fingerprint {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.hash.update(bytes);
        self.bytes += bytes.len() as u64;
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
impl Fingerprint {
    pub(super) fn digest(self) -> Vec<u8> {
        self.hash.finalize().to_vec()
    }
}

pub(super) struct ChunkWriter<'a> {
    connection: &'a Connection,
    namespace: &'a str,
    owner: &'a str,
    key: &'a str,
    ordinal: usize,
    buffer: Vec<u8>,
}
impl<'a> ChunkWriter<'a> {
    pub(super) fn new(
        connection: &'a Connection,
        namespace: &'a str,
        owner: &'a str,
        key: &'a str,
    ) -> Self {
        Self {
            connection,
            namespace,
            owner,
            key,
            ordinal: 0,
            buffer: Vec::with_capacity(CHUNK_BYTES),
        }
    }
    fn emit(&mut self) -> std::io::Result<()> {
        if self.buffer.is_empty() {
            return Ok(());
        }
        self.connection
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
            .map_err(std::io::Error::other)?;
        self.ordinal += 1;
        self.buffer.clear();
        Ok(())
    }
}
impl Write for ChunkWriter<'_> {
    fn write(&mut self, mut bytes: &[u8]) -> std::io::Result<usize> {
        let length = bytes.len();
        while !bytes.is_empty() {
            let count = bytes.len().min(CHUNK_BYTES - self.buffer.len());
            self.buffer.extend_from_slice(&bytes[..count]);
            bytes = &bytes[count..];
            if self.buffer.len() == CHUNK_BYTES {
                self.emit()?;
            }
        }
        Ok(length)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.emit()
    }
}

struct ChunkReader<'a> {
    connection: &'a Connection,
    namespace: &'a str,
    owner: &'a str,
    key: &'a str,
    ordinal: usize,
    buffer: Vec<u8>,
    offset: usize,
    fingerprint: Fingerprint,
    expected: (Vec<u8>, u64),
    finished: bool,
}
impl Read for ChunkReader<'_> {
    fn read(&mut self, output: &mut [u8]) -> std::io::Result<usize> {
        if output.is_empty() || self.finished {
            return Ok(0);
        }
        if self.offset == self.buffer.len() {
            // Enforce the physical chunk bound before materializing a blob.
            let chunk: Option<Option<Vec<u8>>> = self
                .connection
                .query_row(
                    "SELECT CASE WHEN typeof(body)='blob'
                        AND length(body) BETWEEN 1 AND ?5 THEN body END
                     FROM entity_chunks WHERE namespace=?1
                        AND owner=?2 AND k=?3 AND ordinal=?4",
                    params![
                        self.namespace,
                        self.owner,
                        self.key,
                        self.ordinal,
                        CHUNK_BYTES,
                    ],
                    |row| row.get(0),
                )
                .optional()
                .map_err(std::io::Error::other)?;
            let Some(chunk) = chunk else {
                self.finished = true;
                let actual = std::mem::take(&mut self.fingerprint);
                if actual.bytes != self.expected.1
                    || actual.digest() != self.expected.0
                {
                    return Err(std::io::Error::other(
                        "entity chunk length or fingerprint mismatch",
                    ));
                }
                return Ok(0);
            };
            self.buffer = chunk.ok_or_else(|| {
                std::io::Error::other("invalid entity chunk type or size")
            })?;
            self.offset = 0;
            self.ordinal += 1;
        }
        let count = output.len().min(self.buffer.len() - self.offset);
        let bytes = &self.buffer[self.offset..self.offset + count];
        output[..count].copy_from_slice(bytes);
        self.fingerprint.write_all(bytes)?;
        self.offset += count;
        Ok(count)
    }
}

pub(super) fn read<T: DeserializeOwned>(
    connection: &Connection,
    namespace: &str,
    owner: &str,
    key: &str,
) -> Result<T> {
    let expected = connection
        .query_row(
            "SELECT fingerprint,bytes FROM entities
         WHERE namespace=?1 AND owner=?2 AND k=?3",
            params![namespace, owner, key],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .map_err(io)?;
    // TODO：用分页消费者接替单个巨型字段的完整解码。
    let chunks = ChunkReader {
        connection,
        namespace,
        owner,
        key,
        ordinal: 0,
        buffer: Vec::new(),
        offset: 0,
        fingerprint: Fingerprint::default(),
        expected,
        finished: false,
    };
    // JSON decoding reads byte by byte; hash and fetch in bounded batches.
    serde_json::from_reader(BufReader::with_capacity(CHUNK_BYTES, chunks))
        .map_err(io)
}

pub(super) fn fingerprint<T: Serialize + ?Sized>(
    value: &T,
) -> Result<(Vec<u8>, u64)> {
    let mut writer = Fingerprint::default();
    serde_json::to_writer(&mut writer, value).map_err(io)?;
    let bytes = writer.bytes;
    Ok((writer.digest(), bytes))
}
