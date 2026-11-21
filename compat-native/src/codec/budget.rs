//! Incremental output budget: reject a container header before Serde enters
//! its children, and reject blob lengths before copying their payload bytes.
//! Complete input validation (including duplicate keys) remains in scan.rs.
use super::*;

#[derive(Clone, Copy, Default)]
enum Stage {
    #[default]
    Marker,
    Header {
        marker: u8,
        width: usize,
        used: usize,
        bytes: [u8; 4],
    },
    Body(usize),
}
#[derive(Default)]
pub(super) struct Budget {
    stage: Stage,
    containers: Vec<Container>,
    nodes: usize,
}

struct Container {
    remaining: usize,
    map: bool,
}
impl Budget {
    pub(super) fn accept(&mut self, mut bytes: &[u8]) -> Result<()> {
        while !bytes.is_empty() {
            match self.stage {
                Stage::Marker => {
                    if self.containers.len() > MAX_DEPTH {
                        return Err(CodecError::Limit("depth"));
                    }
                    self.value_node()?;
                    let marker = bytes[0];
                    bytes = &bytes[1..];
                    self.marker(marker)?;
                }
                Stage::Body(remaining) => {
                    let count = remaining.min(bytes.len());
                    bytes = &bytes[count..];
                    self.body(remaining - count);
                }
                Stage::Header {
                    marker,
                    width,
                    used,
                    bytes: mut header,
                } => {
                    let count = (width - used).min(bytes.len());
                    header[used..used + count].copy_from_slice(&bytes[..count]);
                    bytes = &bytes[count..];
                    let used = used + count;
                    if used == width {
                        let length = header[..width]
                            .iter()
                            .fold(0usize, |value, byte| (value << 8) | usize::from(*byte));
                        self.header(marker, length)?;
                    } else {
                        self.stage = Stage::Header {
                            marker,
                            width,
                            used,
                            bytes: header,
                        };
                    }
                }
            }
        }
        Ok(())
    }
    fn complete(&mut self) {
        self.stage = Stage::Marker;
        while let Some(remaining) = self.containers.last_mut() {
            remaining.remaining -= 1;
            if remaining.remaining != 0 {
                return;
            }
            self.containers.pop();
        }
    }
    fn body(&mut self, length: usize) {
        if length == 0 {
            self.complete();
        } else {
            self.stage = Stage::Body(length);
        }
    }
    fn container(&mut self, length: usize, map: bool) -> Result<()> {
        if length > MAX_CONTAINER_ITEMS {
            return Err(CodecError::Limit("container"));
        }
        if length > MAX_NODES.saturating_sub(self.nodes) {
            return Err(CodecError::Limit("nodes"));
        }
        if length == 0 {
            self.complete();
        } else {
            self.containers.push(Container {
                remaining: length * if map { 2 } else { 1 },
                map,
            });
            self.stage = Stage::Marker;
        }
        Ok(())
    }
    fn value_node(&mut self) -> Result<()> {
        // Map keys have the same string-size bound but do not consume a value
        // node, matching the input scanner's published accounting exactly.
        let key = self
            .containers
            .last()
            .is_some_and(|container| container.map && container.remaining % 2 == 0);
        if !key {
            self.nodes += 1;
            if self.nodes > MAX_NODES {
                return Err(CodecError::Limit("nodes"));
            }
        }
        Ok(())
    }
    fn header(&mut self, marker: u8, length: usize) -> Result<()> {
        match marker {
            0xc4..=0xc6 => {
                if length > MAX_BINARY_BYTES {
                    return Err(CodecError::Limit("binary"));
                }
                self.body(length);
            }
            0xd9..=0xdb => {
                if length > MAX_STRING_BYTES {
                    return Err(CodecError::Limit("string"));
                }
                self.body(length);
            }
            0xdc..=0xdf => return self.container(length, marker >= 0xde),
            _ => return Err(CodecError::Invalid("output header")),
        }
        Ok(())
    }
    fn marker(&mut self, marker: u8) -> Result<()> {
        let width = match marker {
            0x00..=0x7f | 0xe0..=0xff | 0xc0 | 0xc2 | 0xc3 => {
                self.complete();
                return Ok(());
            }
            0xa0..=0xbf => {
                self.body(usize::from(marker & 0x1f));
                return Ok(());
            }
            0x90..=0x9f => return self.container(usize::from(marker & 0x0f), false),
            0x80..=0x8f => return self.container(usize::from(marker & 0x0f), true),
            0xcc | 0xd0 => {
                self.body(1);
                return Ok(());
            }
            0xcd | 0xd1 => {
                self.body(2);
                return Ok(());
            }
            0xca | 0xce | 0xd2 => {
                self.body(4);
                return Ok(());
            }
            0xcb | 0xcf | 0xd3 => {
                self.body(8);
                return Ok(());
            }
            0xc4 | 0xd9 => 1,
            0xc5 | 0xda | 0xdc | 0xde => 2,
            0xc6 | 0xdb | 0xdd | 0xdf => 4,
            _ => return Err(CodecError::Invalid("output marker")),
        };
        self.stage = Stage::Header {
            marker,
            width,
            used: 0,
            bytes: [0; 4],
        };
        Ok(())
    }
}
