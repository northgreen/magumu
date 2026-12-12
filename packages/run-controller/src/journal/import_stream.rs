//! 旧 Snapshot JSONL 的有界流式解析器。
//!
//! 每次调用只消费一行，只有换行终止的根对象返回 Complete。
//! 调用方为每行开启独立代次；Truncated 或错误时回滚该代次。
//! 重复键交给数据库 sink 的唯一约束检查，包括转义后相同的键。
//! 源文件由调用方只读打开，本模块只推进 reader。

mod grammar;
mod strings;
#[cfg(test)]
mod tests;

use std::{fmt, io::BufRead};

/// 解析器与接收端共用的显式错误。
#[derive(Debug)]
pub(super) enum Error {
    /// 输入读取失败。
    Io(std::io::Error),
    /// 完整行的 JSON 语法错误。
    InvalidJson(&'static str),
    /// 配置或输入超过有界资源限制。
    Limit(&'static str),
    /// 接收端失败；立即交回调用方回滚。
    Sink(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(f, "JSONL input: {error}"),
            Self::InvalidJson(reason) => write!(f, "invalid JSONL: {reason}"),
            Self::Limit(reason) => write!(f, "JSONL limit: {reason}"),
            Self::Sink(reason) => write!(f, "JSONL sink: {reason}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}

impl From<std::io::Error> for Error {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

/// 接收端可直接返回自己的失败信息。
pub(super) type Result<T> = std::result::Result<T, Error>;

/// 单条记录的解析结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RecordState {
    /// 完整对象及终止换行已消费，可提交当前代次。
    Complete,
    /// 尚未读到任何字节即遇到 EOF。
    EndOfFile,
    /// 末行缺少换行；调用方回滚已经输出的 token。
    Truncated,
}

/// 内存限制；全部参数必须大于零。
#[derive(Debug, Clone, Copy)]
pub(super) struct Limits {
    /// 容器层数，根对象计为一层；使用显式栈。
    pub(super) depth: usize,
    /// 键的原始转义字节数上限，排除引号。
    pub(super) key_bytes: usize,
    /// 数字或字面值的原始字节数上限。
    pub(super) scalar_bytes: usize,
    /// 字符串、空白及分隔字节每块上限。
    pub(super) chunk_bytes: usize,
}

/// 借用仅在 consume 调用期间有效；接收端可立即写入数据库。
///
/// Key.raw 是引号内的原始字节，decoded 用于唯一约束和字段路由。
/// StringChunk 保留转义，可在 UTF-8 或转义序列中间分块。
/// Raw 提供冒号、逗号、空白和最终换行，支持原样复制。
/// Key 和 Scalar 各自受独立限制，其余字节块受 chunk_bytes 限制。
#[derive(Debug)]
pub(super) enum Token<'a> {
    BeginObject,
    EndObject,
    BeginArray,
    EndArray,
    Key { decoded: &'a str, raw: &'a [u8] },
    StringStart,
    StringChunk(&'a [u8]),
    StringEnd,
    Scalar(&'a [u8]),
    Raw(&'a [u8]),
}

/// 每个对象的重复键由接收端按解码后的键检查。
/// 接收端应在 Complete 后提交，在其他结果后回滚。
pub(super) trait Sink {
    fn consume(&mut self, token: Token<'_>) -> Result<()>;
}

/// 读取一条根对象记录，工作内存由 Limits 和 reader 缓冲大小决定。
///
/// 语法错误扫描至当前行末：有换行时报错，EOF 时返回 Truncated。
/// 资源超限、I/O 和 sink 错误立即返回，reader 此时可能停在行中。
/// 即使根对象完整，缺少最终换行仍返回 Truncated。
pub(super) fn parse_record(
    reader: &mut impl BufRead,
    sink: &mut impl Sink,
    limits: Limits,
) -> Result<RecordState> {
    if [
        limits.depth,
        limits.key_bytes,
        limits.scalar_bytes,
        limits.chunk_bytes,
    ]
    .contains(&0)
    {
        return Err(Error::Limit("all limits must be positive"));
    }
    let mut parser = Parser {
        reader,
        sink,
        limits,
    };
    if parser.peek()?.is_none() {
        return Ok(RecordState::EndOfFile);
    }
    match parser.record() {
        Err(error @ Error::InvalidJson(_)) => {
            if parser.discard_line()? {
                Err(error)
            } else {
                Ok(RecordState::Truncated)
            }
        }
        result => result,
    }
}

struct Parser<'a, R, S> {
    reader: &'a mut R,
    sink: &'a mut S,
    limits: Limits,
}

impl<R: BufRead, S: Sink> Parser<'_, R, S> {
    fn peek(&mut self) -> Result<Option<u8>> {
        Ok(self.reader.fill_buf()?.first().copied())
    }

    fn take(&mut self) -> Result<u8> {
        match self.peek()? {
            None | Some(b'\n') => Err(Error::InvalidJson("unfinished value")),
            Some(byte) => {
                self.reader.consume(1);
                Ok(byte)
            }
        }
    }

    fn discard_line(&mut self) -> Result<bool> {
        loop {
            let bytes = self.reader.fill_buf()?;
            if bytes.is_empty() {
                return Ok(false);
            }
            let newline = bytes.iter().position(|byte| *byte == b'\n');
            let length = newline.map_or(bytes.len(), |index| index + 1);
            self.reader.consume(length);
            if newline.is_some() {
                return Ok(true);
            }
        }
    }

    fn whitespace(&mut self) -> Result<()> {
        loop {
            let bytes = self.reader.fill_buf()?;
            let length = bytes
                .iter()
                .take(self.limits.chunk_bytes)
                .take_while(|byte| matches!(byte, b' ' | b'\t' | b'\r'))
                .count();
            if length == 0 {
                return Ok(());
            }
            self.sink.consume(Token::Raw(&bytes[..length]))?;
            self.reader.consume(length);
        }
    }

    fn punctuation(&mut self, expected: u8) -> Result<()> {
        if self.take()? != expected {
            return Err(Error::InvalidJson("unexpected punctuation"));
        }
        self.sink.consume(Token::Raw(&[expected]))
    }
}
