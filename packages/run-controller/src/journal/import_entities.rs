//! 将旧 Snapshot 的 token 流路由到现有实体存储。
//!
//! 每个 leaf 直接写入 EntitySink；事务由 EntityJournal 持有。
//! 对象键唯一性按完整 JSON Pointer 写入 TEMP 表，内存只保留解析栈。
mod defaults;
mod routes;
#[cfg(test)]
mod tests;
mod tokens;

use super::{entities::EntitySink, import_stream as stream};
use crate::Result;
use std::io::BufRead;
use stream::{Limits, RecordState, Token};

/// 完整行返回根水位；EOF 和尾部残片交由外层事务回滚。
pub(super) fn import_record(
    reader: &mut impl BufRead,
    sink: &mut EntitySink<'_>,
) -> Result<Option<(u64, u64)>> {
    import_with_limits(
        reader,
        sink,
        Limits {
            depth: 128,
            key_bytes: 64 * 1024,
            scalar_bytes: 1024,
            chunk_bytes: 16 * 1024,
        },
    )
}

fn import_with_limits(
    reader: &mut impl BufRead,
    sink: &mut EntitySink<'_>,
    limits: Limits,
) -> Result<Option<(u64, u64)>> {
    let mut router = Router {
        sink,
        stack: Vec::new(),
        path: String::new(),
        writing: false,
        string: None,
        sequence: None,
        next_id: None,
        failure: None,
    };
    let state = stream::parse_record(reader, &mut router, limits);
    if let Some(error) = router.failure {
        return Err(error);
    }
    match state.map_err(|error| crate::Error::Io(error.to_string()))? {
        RecordState::Complete => Ok(Some((
            router.sequence.ok_or_else(|| io("missing sequence"))?,
            router.next_id.ok_or_else(|| io("missing next_id"))?,
        ))),
        RecordState::EndOfFile | RecordState::Truncated => Ok(None),
    }
}

fn io(reason: impl std::fmt::Display) -> crate::Error {
    crate::Error::Io(format!("snapshot import: {reason}"))
}

#[derive(Clone)]
enum Route {
    Root,
    Map(&'static str, bool),
    List(String, String),
    Sessions,
    Session(String),
    Runs,
    Run(String),
    Recovery(String),
    Materialized(String),
    Collaboration,
    Opaque,
    Skip,
}

struct Frame {
    route: Route,
    object: bool,
    pending: Option<String>,
    ordinal: u64,
    seen: u64,
    path_base: usize,
    leaf_root: bool,
}

struct Started {
    route: Route,
    path_base: usize,
    leaf_root: bool,
}

struct Router<'a, 'db> {
    sink: &'a mut EntitySink<'db>,
    stack: Vec<Frame>,
    path: String,
    writing: bool,
    string: Option<Started>,
    sequence: Option<u64>,
    next_id: Option<u64>,
    failure: Option<crate::Error>,
}

impl stream::Sink for Router<'_, '_> {
    fn consume(&mut self, token: Token<'_>) -> stream::Result<()> {
        self.token(token).map_err(|error| {
            self.failure = Some(error);
            stream::Error::Sink("entity routing failed".into())
        })
    }
}
