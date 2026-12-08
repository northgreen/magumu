//! ABI v2 的 MessagePack `[2, payload]`：具名字段及显式字符串枚举标签
//!
//! 输入先预扫描完整帧再让 Serde 构建值树；输出在序列化期间逐项检查预算。
//! 严格 schema 读取器拒绝位置数组，错误保留限制、帧损坏与 schema 的区别
mod budget;
mod scan;
pub(crate) mod strict;

use serde::{Serialize, de::DeserializeOwned};
use std::{fmt, io};

/// 包含版本封包的完整帧字节上限
pub const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;
/// 载荷容器的最大嵌套深度
pub const MAX_DEPTH: usize = 64;
/// 单个数组或映射的最大元素数
pub const MAX_CONTAINER_ITEMS: usize = 65_536;
/// 载荷值节点总量上限；映射键不计为值节点
pub const MAX_NODES: usize = 262_144;
/// 单个 UTF-8 字符串（包括映射键）的字节上限
pub const MAX_STRING_BYTES: usize = 1024 * 1024;
/// 单个 MessagePack bin 的字节上限
pub const MAX_BINARY_BYTES: usize = 8 * 1024 * 1024;

/// 解析或编码拒绝原因；不包含宿主调用与模块业务错误
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CodecError {
    /// 超过给定名称的预算
    Limit(&'static str),
    /// 帧在声明的内容结束前中断
    Truncated,
    /// 完整载荷后仍有多余字节
    Trailing,
    /// 封包前缀不是固定的 ABI v2
    Version,
    /// 基础编码不满足协议约束，例如非有限浮点或非法 UTF-8
    Invalid(&'static str),
    /// 同一映射重复声明键
    DuplicateKey,
    /// 帧合法但不符合目标协议类型
    Schema(String),
}
impl fmt::Display for CodecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "native MessagePack v2: {self:?}")
    }
}
impl std::error::Error for CodecError {}

type Result<T> = std::result::Result<T, CodecError>;

/// 先让预算接受当前片段，再扩容输出，避免整帧分配后才发现超限
struct FrameWriter {
    bytes: Vec<u8>,
    budget: budget::Budget,
    error: Option<CodecError>,
}
impl io::Write for FrameWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > MAX_FRAME_BYTES.saturating_sub(self.bytes.len()) {
            self.error = Some(CodecError::Limit("frame"));
            return Err(io::Error::other("native frame limit"));
        }
        if let Err(error) = self.budget.accept(bytes) {
            self.error = Some(error.clone());
            return Err(io::Error::other(error));
        }
        self.bytes.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// 按具名字段编码并返回拥有型帧；预算或 schema 错误不返回部分输出
pub fn encode<T: Serialize>(value: &T) -> Result<Vec<u8>> {
    let mut writer = FrameWriter {
        bytes: vec![0x92, 0x02],
        budget: budget::Budget::default(),
        error: None,
    };
    let mut serializer =
        rmp_serde::Serializer::new(&mut writer).with_struct_map();
    if let Err(error) = value.serialize(&mut serializer) {
        return Err(writer
            .error
            .take()
            .unwrap_or_else(|| CodecError::Schema(error.to_string())));
    }
    scan::validate(&writer.bytes)?;
    Ok(writer.bytes)
}

/// 带 map-only 读取器的协议根，包括所有嵌套 schema 对象
///
/// 任意 Serde DTO 不能直接成为协议根，以免默认的位置数组回退绕过具名字段约束
pub trait ProtocolDecode: DeserializeOwned {
    /// 读取已剥离两字节封包的载荷，schema 不符返回错误
    ///
    /// 实现必须显式检查根及嵌套 schema 的具名字段；输入预算由 decode 预扫描
    fn decode_payload(bytes: &[u8]) -> Result<Self>;
}

/// 完整预扫描后读取目标协议类型；版本、预算、尾随或 schema 错误直接返回
pub fn decode<T: ProtocolDecode>(bytes: &[u8]) -> Result<T> {
    scan::validate(bytes)?;
    // 固定版本封包不依赖 Rust 类型推导，预扫描已验证这两个字节
    T::decode_payload(&bytes[2..])
}

#[cfg(test)]
mod strict_tests;
#[cfg(test)]
mod tests;
