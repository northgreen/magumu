//! ABI v2: MessagePack `[2, payload]`, named fields and explicit string enum tags.
//! Validate the complete bounded frame before Serde can allocate a value tree.
mod budget;
mod scan;
pub(crate) mod strict;

use serde::{Serialize, de::DeserializeOwned};
use std::{fmt, io};

pub const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_DEPTH: usize = 64;
pub const MAX_CONTAINER_ITEMS: usize = 65_536;
pub const MAX_NODES: usize = 262_144;
pub const MAX_STRING_BYTES: usize = 1024 * 1024;
pub const MAX_BINARY_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CodecError {
    Limit(&'static str),
    Truncated,
    Trailing,
    Version,
    Invalid(&'static str),
    DuplicateKey,
    Schema(String),
}
impl fmt::Display for CodecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "native MessagePack v2: {self:?}")
    }
}
impl std::error::Error for CodecError {}

type Result<T> = std::result::Result<T, CodecError>;

/// Writer bounds output while serialization is in progress, not after allocation.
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

pub fn encode<T: Serialize>(value: &T) -> Result<Vec<u8>> {
    let mut writer = FrameWriter {
        bytes: vec![0x92, 0x02],
        budget: budget::Budget::default(),
        error: None,
    };
    let mut serializer = rmp_serde::Serializer::new(&mut writer).with_struct_map();
    if let Err(error) = value.serialize(&mut serializer) {
        return Err(writer
            .error
            .take()
            .unwrap_or_else(|| CodecError::Schema(error.to_string())));
    }
    scan::validate(&writer.bytes)?;
    Ok(writer.bytes)
}

/// A protocol root with a map-only reader, including its nested schema objects.
/// Arbitrary Serde DTOs are not ABI roots: their default positional fallback
/// would bypass the native protocol's named-field contract.
pub trait ProtocolDecode: DeserializeOwned {
    fn decode_payload(bytes: &[u8]) -> Result<Self>;
}

pub fn decode<T: ProtocolDecode>(bytes: &[u8]) -> Result<T> {
    scan::validate(bytes)?;
    // The fixed envelope is deliberately not inferred from the Rust type.
    T::decode_payload(&bytes[2..])
}

#[cfg(test)]
mod strict_tests;
#[cfg(test)]
mod tests;
