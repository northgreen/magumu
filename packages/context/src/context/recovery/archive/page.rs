//! JSON原文分页只保留目标Unicode标量窗口，完整编码流直接计数。
use super::*;
use std::io::Write;

pub(super) fn serialized<T: serde::Serialize + ?Sized>(
    source: SourceRef,
    ordinal: usize,
    value: &T,
    offset: usize,
    limit: usize,
) -> RecoveryResult<SourcePage> {
    let mut writer = PageWriter {
        text: String::new(),
        offset,
        limit,
        total: 0,
        scalar: [0; 4],
        used: 0,
        width: 0,
    };
    serde_json::to_writer(&mut writer, value)
        .map_err(|_| RecoveryError::SourceChanged)?;
    if writer.used != 0 {
        return Err(RecoveryError::SourceChanged);
    }
    if offset > writer.total {
        return Err(RecoveryError::InvalidPage);
    }
    let end = offset + writer.text.chars().count();
    Ok(SourcePage {
        source,
        ordinal,
        text: writer.text,
        offset,
        total_chars: writer.total,
        next_offset: (end < writer.total).then_some(end),
    })
}

struct PageWriter {
    text: String,
    offset: usize,
    limit: usize,
    total: usize,
    scalar: [u8; 4],
    used: usize,
    width: usize,
}

impl PageWriter {
    fn push(&mut self, character: char) -> std::io::Result<()> {
        if self.total >= self.offset && self.total - self.offset < self.limit {
            self.text.push(character);
        }
        self.total = self
            .total
            .checked_add(1)
            .ok_or_else(|| std::io::Error::other("source length overflow"))?;
        Ok(())
    }
}

impl Write for PageWriter {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        for &byte in bytes {
            if self.used == 0 && byte.is_ascii() {
                self.push(char::from(byte))?;
                continue;
            }
            if self.used == 0 {
                self.width = match byte {
                    0xc2..=0xdf => 2,
                    0xe0..=0xef => 3,
                    0xf0..=0xf4 => 4,
                    _ => return Err(std::io::Error::other("invalid UTF-8")),
                };
            }
            self.scalar[self.used] = byte;
            self.used += 1;
            if self.used == self.width {
                let scalar = std::str::from_utf8(&self.scalar[..self.used])
                    .map_err(std::io::Error::other)?;
                let character = scalar
                    .chars()
                    .next()
                    .ok_or_else(|| std::io::Error::other("empty scalar"))?;
                self.push(character)?;
                self.used = 0;
            }
        }
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn serialized_page_matches_full_json_without_retaining_it(
            text in ".{0,4096}", offset in 0usize..5000,
            limit in 1usize..128,
        ) {
            let encoded = serde_json::to_string(&text).unwrap();
            let total = encoded.chars().count();
            let source = SourceRef {
                project: Default::default(), session: 1, message: 1,
                part: SourcePart::Message, call: None, digest: 0,
            };
            let actual = serialized(source, 17, &text, offset, limit);
            if offset > total {
                prop_assert!(matches!(actual, Err(RecoveryError::InvalidPage)));
            } else {
                let actual = actual.unwrap();
                let expected: String = encoded.chars().skip(offset)
                    .take(limit).collect();
                prop_assert_eq!(&actual.text, &expected);
                prop_assert_eq!(actual.total_chars, total);
                prop_assert_eq!(actual.ordinal, 17);
                prop_assert_eq!(actual.next_offset,
                    (offset + expected.chars().count() < total)
                        .then_some(offset + expected.chars().count()));
                prop_assert!(actual.text.len() <= limit * 4);
            }
        }
    }
}
