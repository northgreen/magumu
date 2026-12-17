use super::*;
use magumu_session_api::{Message, SourceRef};
use std::io::{self, Write};
use unicode_segmentation::UnicodeSegmentation;

pub(super) struct HashWriter(pub Sha256);
impl Write for HashWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.update(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// 有界编码器在达到上限时停止，巨型来源字段不会先整体分配。
struct LimitedWriter {
    bytes: Vec<u8>,
    limit: usize,
}
impl Write for LimitedWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > self.limit.saturating_sub(self.bytes.len()) {
            return Err(io::Error::other("metadata budget exceeded"));
        }
        self.bytes.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
pub(super) fn bounded_json(
    value: &impl serde::Serialize,
    limit: usize,
) -> HistoryResult<Vec<u8>> {
    let mut writer = LimitedWriter {
        bytes: vec![],
        limit,
    };
    serde_json::to_writer(&mut writer, value)
        .map_err(|_| HistoryError::BudgetExceeded)?;
    Ok(writer.bytes)
}

struct ChunkWriter<'a> {
    connection: &'a Connection,
    source: &'a SourceRef,
    field: i64,
    limit: usize,
    chunk: i64,
    byte_offset: i64,
    buffer: Vec<u8>,
    failure: Option<HistoryError>,
}
impl ChunkWriter<'_> {
    fn store(&mut self, ends: bool) -> HistoryResult<()> {
        if self.buffer.is_empty() {
            return Ok(());
        }
        let next_offset = self
            .byte_offset
            .checked_add(self.buffer.len() as i64)
            .ok_or(HistoryError::StorageFull)?;
        let inserted = self
            .connection
            .execute(
                "INSERT INTO chunks VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
                params![
                    self.source.project.id,
                    key(self.source.session),
                    key(self.source.message),
                    self.field,
                    self.chunk,
                    self.buffer,
                    ends,
                    self.byte_offset,
                ],
            )
            .map_err(sql_error)?;
        if inserted != 1 {
            return Err(HistoryError::Conflict);
        }
        self.chunk =
            self.chunk.checked_add(1).ok_or(HistoryError::StorageFull)?;
        self.byte_offset = next_offset;
        self.buffer.clear();
        Ok(())
    }
}
impl Write for ChunkWriter<'_> {
    fn write(&mut self, mut bytes: &[u8]) -> io::Result<usize> {
        let count = bytes.len();
        while !bytes.is_empty() {
            let take = bytes.len().min(self.limit - self.buffer.len());
            self.buffer.extend_from_slice(&bytes[..take]);
            bytes = &bytes[take..];
            if self.buffer.len() == self.limit
                && let Err(error) = self.store(true)
            {
                self.failure = Some(error);
                return Err(io::Error::other("history chunk write failed"));
            }
        }
        Ok(count)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub(super) fn persist(
    connection: &Connection,
    source: &SourceRef,
    message: &Message,
    limit: usize,
) -> HistoryResult<()> {
    let mut writer = ChunkWriter {
        connection,
        source,
        field: 0,
        limit,
        chunk: 0,
        byte_offset: 0,
        buffer: Vec::new(),
        failure: None,
    };
    let result = serde_json::to_writer(&mut writer, message);
    if let Some(error) = writer.failure.take() {
        return Err(error);
    }
    result.map_err(|error| HistoryError::Io(error.to_string()))?;
    writer.store(true)?;
    writer.field = 1;
    writer.chunk = 0;
    writer.byte_offset = 0;
    persist_content(&mut writer, &message.content)
}

fn persist_content(
    writer: &mut ChunkWriter<'_>,
    text: &str,
) -> HistoryResult<()> {
    // 普通字素聚合成块；巨型组合字素分块落盘并标记可续读接缝。
    for grapheme in text.graphemes(true) {
        if writer.buffer.len() + grapheme.len() > writer.limit {
            writer.store(true)?;
        }
        let mut rest = grapheme;
        while rest.len() > writer.limit {
            let mut end = writer.limit;
            while !rest.is_char_boundary(end) {
                end -= 1;
            }
            writer.buffer.extend_from_slice(&rest.as_bytes()[..end]);
            writer.store(false)?;
            rest = &rest[end..];
        }
        writer.buffer.extend_from_slice(rest.as_bytes());
    }
    writer.store(true)
}
