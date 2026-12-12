//! 跨 reader 缓冲及输出块的字符串校验。
use super::{Error, Parser, Result, Sink, Token};
use std::io::BufRead;

#[derive(Default)]
enum Escape {
    #[default]
    Plain,
    Slash,
    Hex {
        value: u16,
        left: u8,
        low: bool,
    },
    LowSlash,
    LowU,
}

#[derive(Default)]
struct StringGrammar {
    escape: Escape,
    continuation: u8,
    minimum: u8,
    maximum: u8,
}

impl StringGrammar {
    /// 返回 true 表示当前字节为终止引号。
    fn byte(&mut self, byte: u8) -> Result<bool> {
        if self.continuation > 0 {
            if byte < self.minimum || byte > self.maximum {
                return Err(Error::InvalidJson("invalid UTF-8 continuation"));
            }
            self.continuation -= 1;
            self.minimum = 0x80;
            self.maximum = 0xbf;
            return Ok(false);
        }
        match self.escape {
            Escape::Plain => return self.plain(byte),
            Escape::Slash => {
                self.escape = match byte {
                    b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't' => {
                        Escape::Plain
                    }
                    b'u' => Escape::Hex {
                        value: 0,
                        left: 4,
                        low: false,
                    },
                    _ => return Err(Error::InvalidJson("invalid escape")),
                }
            }
            Escape::Hex { value, left, low } => {
                self.hex(byte, value, left, low)?;
            }
            Escape::LowSlash if byte == b'\\' => self.escape = Escape::LowU,
            Escape::LowU if byte == b'u' => {
                self.escape = Escape::Hex {
                    value: 0,
                    left: 4,
                    low: true,
                };
            }
            _ => return Err(Error::InvalidJson("missing low surrogate")),
        }
        Ok(false)
    }

    fn plain(&mut self, byte: u8) -> Result<bool> {
        match byte {
            b'"' => return Ok(true),
            b'\\' => self.escape = Escape::Slash,
            0..=0x1f => return Err(Error::InvalidJson("control in string")),
            0x20..=0x7f => {}
            0xc2..=0xdf => self.utf8(1, 0x80, 0xbf),
            0xe0 => self.utf8(2, 0xa0, 0xbf),
            0xe1..=0xec | 0xee..=0xef => self.utf8(2, 0x80, 0xbf),
            0xed => self.utf8(2, 0x80, 0x9f),
            0xf0 => self.utf8(3, 0x90, 0xbf),
            0xf1..=0xf3 => self.utf8(3, 0x80, 0xbf),
            0xf4 => self.utf8(3, 0x80, 0x8f),
            _ => return Err(Error::InvalidJson("invalid UTF-8 leading byte")),
        }
        Ok(false)
    }

    fn utf8(&mut self, remaining: u8, minimum: u8, maximum: u8) {
        self.continuation = remaining;
        self.minimum = minimum;
        self.maximum = maximum;
    }

    fn hex(&mut self, byte: u8, value: u16, left: u8, low: bool) -> Result<()> {
        let digit = match byte {
            b'0'..=b'9' => byte - b'0',
            b'a'..=b'f' => byte - b'a' + 10,
            b'A'..=b'F' => byte - b'A' + 10,
            _ => return Err(Error::InvalidJson("invalid unicode escape")),
        };
        let value = (value << 4) | u16::from(digit);
        if left > 1 {
            self.escape = Escape::Hex {
                value,
                left: left - 1,
                low,
            };
            return Ok(());
        }
        self.escape = match (low, value) {
            (true, 0xdc00..=0xdfff) => Escape::Plain,
            (true, _) | (false, 0xdc00..=0xdfff) => {
                return Err(Error::InvalidJson("invalid unicode surrogate"));
            }
            (false, 0xd800..=0xdbff) => Escape::LowSlash,
            _ => Escape::Plain,
        };
        Ok(())
    }
}

impl<R: BufRead, S: Sink> Parser<'_, R, S> {
    pub(super) fn string(&mut self) -> Result<()> {
        self.take()?;
        self.sink.consume(Token::StringStart)?;
        self.string_body(false)?;
        self.sink.consume(Token::StringEnd)
    }

    pub(super) fn key(&mut self) -> Result<()> {
        self.take()?;
        let raw = self.string_body(true)?;
        let decoded = decode_key(&raw);
        self.sink.consume(Token::Key {
            decoded: &decoded,
            raw: &raw,
        })
    }

    fn string_body(&mut self, key: bool) -> Result<Vec<u8>> {
        let mut grammar = StringGrammar::default();
        let mut raw = Vec::new();
        loop {
            let bytes = self.reader.fill_buf()?;
            if bytes.is_empty() {
                return Err(Error::InvalidJson("unfinished string"));
            }
            let length = bytes.len().min(self.limits.chunk_bytes);
            let mut end = None;
            for (index, byte) in bytes[..length].iter().enumerate() {
                if grammar.byte(*byte)? {
                    end = Some(index);
                    break;
                }
            }
            let copied = end.unwrap_or(length);
            if key {
                if copied > self.limits.key_bytes - raw.len() {
                    return Err(Error::Limit("key bytes"));
                }
                raw.extend_from_slice(&bytes[..copied]);
            } else if copied > 0 {
                self.sink.consume(Token::StringChunk(&bytes[..copied]))?;
            }
            self.reader.consume(copied + usize::from(end.is_some()));
            if end.is_some() {
                return Ok(raw);
            }
        }
    }
}

/// 输入已经通过完整 UTF-8、转义和代理对校验。
fn decode_key(raw: &[u8]) -> String {
    let text = std::str::from_utf8(raw).expect("validated key UTF-8");
    let mut chars = text.chars();
    let mut decoded = String::new();
    while let Some(character) = chars.next() {
        if character != '\\' {
            decoded.push(character);
            continue;
        }
        let escaped = match chars.next().expect("validated escape") {
            '"' => '"',
            '\\' => '\\',
            '/' => '/',
            'b' => '\u{8}',
            'f' => '\u{c}',
            'n' => '\n',
            'r' => '\r',
            't' => '\t',
            'u' => decode_unicode(&mut chars),
            _ => unreachable!("validated escape"),
        };
        decoded.push(escaped);
    }
    decoded
}

fn decode_unicode(chars: &mut std::str::Chars<'_>) -> char {
    let first = hex_unit(chars);
    let code = if (0xd800..=0xdbff).contains(&first) {
        assert_eq!(chars.next(), Some('\\'));
        assert_eq!(chars.next(), Some('u'));
        0x10000 + ((first - 0xd800) << 10) + (hex_unit(chars) - 0xdc00)
    } else {
        first
    };
    char::from_u32(code).expect("validated unicode scalar")
}

fn hex_unit(chars: &mut std::str::Chars<'_>) -> u32 {
    (0..4).fold(0, |value, _| {
        (value << 4) | chars.next().unwrap().to_digit(16).unwrap()
    })
}
