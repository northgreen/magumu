//! 原文摘要指纹沿用旧 JSON 数组编码，增量输入只保留常量状态。
use crate::{Message, Result};
use std::io::{self, Write};

const INITIAL: u64 = 0xcbf29ce484222325;

struct Anchor {
    hash: u64,
    bytes: usize,
}

impl Anchor {
    fn new() -> Self {
        Self {
            hash: INITIAL,
            bytes: 0,
        }
    }

    fn feed(&mut self, bytes: &[u8]) {
        for byte in bytes {
            self.hash =
                (self.hash ^ u64::from(*byte)).wrapping_mul(0x100000001b3);
        }
        self.bytes = self.bytes.saturating_add(bytes.len());
    }
}

impl Write for Anchor {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.feed(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// 对原始消息编码计算确定性锚点，用于检测来源变更。
pub fn digest(messages: &[Message]) -> u64 {
    let mut writer = Anchor::new();
    match serde_json::to_writer(&mut writer, messages) {
        Ok(()) => writer.hash,
        Err(_) => INITIAL,
    }
}

pub(super) struct MessageDigest {
    writer: Anchor,
    nonempty: bool,
}

impl MessageDigest {
    pub(super) fn new() -> Self {
        let mut writer = Anchor::new();
        writer.feed(b"[");
        Self {
            writer,
            nonempty: false,
        }
    }

    /// 返回该组独立编码为 JSON 数组的大小，同时推进整个区间的指纹。
    pub(super) fn append(&mut self, messages: &[Message]) -> Result<usize> {
        self.writer.bytes = 2;
        let joins_previous = self.nonempty && !messages.is_empty();
        for message in messages {
            if self.nonempty {
                self.writer.feed(b",");
            }
            serde_json::to_writer(&mut self.writer, message)?;
            self.nonempty = true;
        }
        Ok(self.writer.bytes - usize::from(joins_previous))
    }

    pub(super) fn finish(mut self) -> u64 {
        self.writer.feed(b"]");
        self.writer.hash
    }
}
