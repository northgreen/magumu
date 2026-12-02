//! 借用输入的完整帧预扫描，不构建值树；在分配重复键集合前检查最小预算
//! 深度、节点、UTF-8、有限浮点与尾随字节在进入 Serde 前统一拒绝
use super::*;
use std::collections::BTreeSet;

pub(super) fn validate(bytes: &[u8]) -> Result<()> {
    if bytes.len() > MAX_FRAME_BYTES {
        return Err(CodecError::Limit("frame"));
    }
    if bytes.len() < 2 {
        return Err(CodecError::Truncated);
    }
    if bytes[..2] != [0x92, 0x02] {
        return Err(CodecError::Version);
    }
    let mut scanner = Scanner {
        bytes,
        position: 2,
        nodes: 0,
    };
    scanner.value(0)?;
    if scanner.position != bytes.len() {
        return Err(CodecError::Trailing);
    }
    Ok(())
}

struct Scanner<'a> {
    bytes: &'a [u8],
    position: usize,
    nodes: usize,
}
impl<'a> Scanner<'a> {
    fn take(&mut self, count: usize) -> Result<&'a [u8]> {
        let end = self
            .position
            .checked_add(count)
            .ok_or(CodecError::Truncated)?;
        let bytes = self
            .bytes
            .get(self.position..end)
            .ok_or(CodecError::Truncated)?;
        self.position = end;
        Ok(bytes)
    }
    fn byte(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    fn length(&mut self, width: usize) -> Result<usize> {
        let bytes = self.take(width)?;
        Ok(bytes
            .iter()
            .fold(0usize, |value, byte| (value << 8) | usize::from(*byte)))
    }
    fn string(&mut self, marker: u8) -> Result<&'a str> {
        let length = match marker {
            0xa0..=0xbf => usize::from(marker & 0x1f),
            0xd9 => self.length(1)?,
            0xda => self.length(2)?,
            0xdb => self.length(4)?,
            _ => return Err(CodecError::Invalid("map key must be a string")),
        };
        if length > MAX_STRING_BYTES {
            return Err(CodecError::Limit("string"));
        }
        std::str::from_utf8(self.take(length)?)
            .map_err(|_| CodecError::Invalid("UTF-8"))
    }
    fn container(
        &mut self,
        count: usize,
        map: bool,
        depth: usize,
    ) -> Result<()> {
        if count > MAX_CONTAINER_ITEMS {
            return Err(CodecError::Limit("container"));
        }
        // 键不计值节点，每项至少有一个值；分配键集合前先拒绝不可能的预算
        if count > MAX_NODES.saturating_sub(self.nodes) {
            return Err(CodecError::Limit("nodes"));
        }
        // 数组每项至少一字节，映射至少两字节；遍历/分配前拒绝虚报的长度
        let minimum = count * if map { 2 } else { 1 };
        if minimum > self.bytes.len().saturating_sub(self.position) {
            return Err(CodecError::Truncated);
        }
        let mut keys = BTreeSet::new();
        for _ in 0..count {
            if map {
                let marker = self.byte()?;
                let key = self.string(marker)?;
                if !keys.insert(key) {
                    return Err(CodecError::DuplicateKey);
                }
                self.named_tag(key)?;
            }
            self.value(depth + 1)?;
        }
        Ok(())
    }
    fn named_tag(&self, key: &str) -> Result<()> {
        // Serde 派生的枚举标识读取器还接受序号整数，原生协议不接受。
        // 同名业务字段仍合法，其值包装成 Wire/Shape 映射而非裸整数，
        // 因此这里不保留业务字段名
        if !matches!(key, "kind" | "operation" | "state") {
            return Ok(());
        }
        let marker =
            *self.bytes.get(self.position).ok_or(CodecError::Truncated)?;
        if matches!(marker, 0x00..=0x7f | 0xcc..=0xd3 | 0xe0..=0xff) {
            return Err(CodecError::Invalid("enum tag must be a string"));
        }
        Ok(())
    }
    fn binary(&mut self, width: usize) -> Result<()> {
        let length = self.length(width)?;
        if length > MAX_BINARY_BYTES {
            return Err(CodecError::Limit("binary"));
        }
        self.take(length)?;
        Ok(())
    }
    fn float(&mut self, width: usize) -> Result<()> {
        let bytes = self.take(width)?;
        let finite = if width == 4 {
            f32::from_be_bytes(bytes.try_into().unwrap()).is_finite()
        } else {
            f64::from_be_bytes(bytes.try_into().unwrap()).is_finite()
        };
        if !finite {
            return Err(CodecError::Invalid("non-finite float"));
        }
        Ok(())
    }
    fn value(&mut self, depth: usize) -> Result<()> {
        if depth > MAX_DEPTH {
            return Err(CodecError::Limit("depth"));
        }
        self.nodes += 1;
        if self.nodes > MAX_NODES {
            return Err(CodecError::Limit("nodes"));
        }
        let marker = self.byte()?;
        match marker {
            0x00..=0x7f | 0xe0..=0xff | 0xc0 | 0xc2 | 0xc3 => Ok(()),
            0xa0..=0xbf | 0xd9..=0xdb => self.string(marker).map(|_| ()),
            0x90..=0x9f => {
                self.container(usize::from(marker & 0x0f), false, depth)
            }
            0x80..=0x8f => {
                self.container(usize::from(marker & 0x0f), true, depth)
            }
            0xc4 => self.binary(1),
            0xc5 => self.binary(2),
            0xc6 => self.binary(4),
            0xca => self.float(4),
            0xcb => self.float(8),
            0xcc | 0xd0 => self.take(1).map(|_| ()),
            0xcd | 0xd1 => self.take(2).map(|_| ()),
            0xce | 0xd2 => self.take(4).map(|_| ()),
            0xcf | 0xd3 => self.take(8).map(|_| ()),
            0xdc..=0xdf => {
                let width = if marker & 1 == 0 { 2 } else { 4 };
                let count = self.length(width)?;
                self.container(count, marker >= 0xde, depth)
            }
            _ => Err(CodecError::Invalid("reserved or extension marker")),
        }
    }
}
