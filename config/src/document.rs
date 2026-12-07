//! 用户配置的 JSONC 边界；位置始终指向原始 UTF-8 文本。
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};
use std::{cell::Cell, collections::BTreeMap, fmt};

/// 原文件的一基行列；列按 Unicode 标量计数，offset 为 UTF-8 字节。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Position {
    /// UTF-8 字节偏移。
    pub offset: usize,
    /// 一基行号。
    pub line: usize,
    /// 一基 Unicode 列号。
    pub column: usize,
}
impl Position {
    /// 从有效 UTF-8 前缀计算末尾坐标；CR、LF、CRLF 使用同一换行规则。
    pub fn after(prefix: &str) -> Self {
        let (offset, line, column, _) =
            advance(prefix, prefix.len(), (0, 1, 1, false));
        Self {
            offset,
            line,
            column,
        }
    }
}

/// 解析游标与文件解码错误共用坐标计算，正常解析仅扫描新增前缀。
fn advance(
    text: &str,
    at: usize,
    cursor: (usize, usize, usize, bool),
) -> (usize, usize, usize, bool) {
    let (offset, mut line, mut column, mut carriage) = cursor;
    for character in text[offset..at].chars() {
        if matches!(character, '\n' | '\r') {
            if character == '\r' || !carriage {
                line += 1;
            }
            column = 1;
        } else {
            column += 1;
        }
        carriage = character == '\r';
    }
    (at, line, column, carriage)
}

/// 文本边界的明确错误，不包含配置值。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocumentError {
    /// JSON Pointer，根节点为空字符串。
    pub pointer: String,
    /// 原始文本位置。
    pub position: Position,
    /// 固定原因标签。
    pub reason: String,
}
impl fmt::Display for DocumentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}:{} pointer={} ({})",
            self.position.line,
            self.position.column,
            self.pointer.escape_debug(),
            self.reason
        )
    }
}
impl std::error::Error for DocumentError {}

/// 已消除文本歧义的配置文档；所有对象已检查重复键。
#[derive(Clone, Debug)]
pub struct ParsedDocument {
    value: Value,
    positions: BTreeMap<String, Position>,
}
impl ParsedDocument {
    /// 接受标准 JSON、行/块注释与尾随逗号，完整消费输入。
    pub fn parse(text: &str) -> Result<Self, DocumentError> {
        let mut parser = Parser {
            text,
            at: if text.starts_with('\u{feff}') { 3 } else { 0 },
            positions: BTreeMap::new(),
            cursor: Cell::new((0, 1, 1, false)),
        };
        let value = parser.value("", 0)?;
        parser.space("")?;
        if parser.at != text.len() {
            return Err(parser.error("", "trailing input"));
        }
        Ok(Self {
            value,
            positions: parser.positions,
        })
    }
    /// 已解析的结构，供 Schema 校验和来源合并使用。
    pub fn value(&self) -> &Value {
        &self.value
    }
    /// 转移结构所有权，保留调用者明确的文件边界。
    pub fn into_value(self) -> Value {
        self.value
    }
    /// 从已解析结构构造类型，不再序列化成文本。
    pub fn decode<T: DeserializeOwned>(&self) -> serde_json::Result<T> {
        serde_json::from_value(self.value.clone())
    }
    /// 为 Schema 错误补充原位置；缺失属性定位最近存在的父节点。
    pub fn error(
        &self,
        pointer: &str,
        reason: impl Into<String>,
    ) -> DocumentError {
        let mut parent = pointer;
        let position = loop {
            if let Some(position) = self.positions.get(parent) {
                break position.clone();
            }
            parent = parent.rsplit_once('/').map_or("", |(p, _)| p);
        };
        DocumentError {
            pointer: pointer.into(),
            position,
            reason: reason.into(),
        }
    }
}

struct Parser<'a> {
    text: &'a str,
    at: usize,
    positions: BTreeMap<String, Position>,
    cursor: Cell<(usize, usize, usize, bool)>,
}
impl Parser<'_> {
    fn position(&self) -> Position {
        // 游标只向前，位置总计扫描每个字符一次。
        let cursor = advance(self.text, self.at, self.cursor.get());
        self.cursor.set(cursor);
        let (_, line, column, _) = cursor;
        Position {
            offset: self.at,
            line,
            column,
        }
    }
    fn error(&self, pointer: &str, reason: &str) -> DocumentError {
        DocumentError {
            pointer: pointer.into(),
            position: self.position(),
            reason: reason.into(),
        }
    }
    fn byte(&self) -> Option<u8> {
        self.text.as_bytes().get(self.at).copied()
    }
    fn take(&mut self, byte: u8) -> bool {
        if self.byte() != Some(byte) {
            return false;
        }
        self.at += 1;
        true
    }
    fn space(&mut self, pointer: &str) -> Result<(), DocumentError> {
        loop {
            while self
                .byte()
                .is_some_and(|b| matches!(b, b' ' | b'\t' | b'\r' | b'\n'))
            {
                self.at += 1;
            }
            let rest = &self.text[self.at..];
            if rest.starts_with("//") {
                self.at += rest.find(['\r', '\n']).unwrap_or(rest.len());
            } else if let Some(comment) = rest.strip_prefix("/*") {
                let Some(end) = comment.find("*/") else {
                    return Err(
                        self.error(pointer, "unterminated block comment")
                    );
                };
                self.at += end + 4;
            } else {
                return Ok(());
            }
        }
    }
    fn value(
        &mut self,
        pointer: &str,
        depth: usize,
    ) -> Result<Value, DocumentError> {
        self.space(pointer)?;
        if depth > 128 {
            return Err(self.error(pointer, "nesting limit"));
        }
        self.positions.insert(pointer.into(), self.position());
        match self.byte() {
            Some(b'{') => self.object(pointer, depth + 1),
            Some(b'[') => self.array(pointer, depth + 1),
            Some(b'"') => self.string(pointer).map(Value::String),
            _ => self.scalar(pointer),
        }
    }
    fn string(&mut self, pointer: &str) -> Result<String, DocumentError> {
        let start = self.at;
        if !self.take(b'"') {
            return Err(self.error(pointer, "expected string"));
        }
        while let Some(byte) = self.byte() {
            self.at += 1;
            match byte {
                b'"' => {
                    let fragment = &self.text[start..self.at];
                    return serde_json::from_str(fragment).map_err(|error| {
                        // serde_json 的列按字节计数；先定位局部字节，再映射原文。
                        let preceding: usize = fragment
                            .split_inclusive('\n')
                            .take(error.line().saturating_sub(1))
                            .map(str::len)
                            .sum();
                        let local =
                            (preceding + error.column()).saturating_sub(1);
                        let mut offset = start + local.min(fragment.len());
                        while !self.text.is_char_boundary(offset) {
                            offset -= 1;
                        }
                        DocumentError {
                            pointer: pointer.into(),
                            position: Position::after(&self.text[..offset]),
                            reason: "invalid string escape".into(),
                        }
                    });
                }
                b'\\' => {
                    if self.byte().is_some() {
                        self.at += 1;
                    }
                }
                _ => {}
            }
        }
        Err(self.error(pointer, "unterminated string"))
    }
    fn scalar(&mut self, pointer: &str) -> Result<Value, DocumentError> {
        let start = self.at;
        while self.byte().is_some_and(|b| {
            !matches!(
                b,
                b' ' | b'\t' | b'\r' | b'\n' | b',' | b']' | b'}' | b'/'
            )
        }) {
            self.at += 1;
        }
        serde_json::from_str(&self.text[start..self.at])
            .map_err(|_| self.error(pointer, "invalid JSON value"))
    }
    fn object(
        &mut self,
        pointer: &str,
        depth: usize,
    ) -> Result<Value, DocumentError> {
        self.at += 1;
        let mut object = Map::new();
        self.space(pointer)?;
        if self.take(b'}') {
            return Ok(Value::Object(object));
        }
        loop {
            self.space(pointer)?;
            let position = self.position();
            let key = self.string(pointer)?;
            let child = child_pointer(pointer, &key);
            if object.contains_key(&key) {
                return Err(DocumentError {
                    pointer: child,
                    position,
                    reason: "duplicate JSON key".into(),
                });
            }
            self.space(&child)?;
            if !self.take(b':') {
                return Err(self.error(&child, "expected colon"));
            }
            object.insert(key, self.value(&child, depth)?);
            if self.end(b'}', pointer)? {
                return Ok(Value::Object(object));
            }
        }
    }
    fn array(
        &mut self,
        pointer: &str,
        depth: usize,
    ) -> Result<Value, DocumentError> {
        self.at += 1;
        let mut array = Vec::new();
        self.space(pointer)?;
        if self.take(b']') {
            return Ok(Value::Array(array));
        }
        loop {
            let child = child_pointer(pointer, &array.len().to_string());
            array.push(self.value(&child, depth)?);
            if self.end(b']', pointer)? {
                return Ok(Value::Array(array));
            }
        }
    }
    fn end(
        &mut self,
        closing: u8,
        pointer: &str,
    ) -> Result<bool, DocumentError> {
        self.space(pointer)?;
        if self.take(closing) {
            return Ok(true);
        }
        if !self.take(b',') {
            return Err(self.error(pointer, "expected comma or end"));
        }
        self.space(pointer)?;
        Ok(self.take(closing))
    }
}
fn child_pointer(parent: &str, key: &str) -> String {
    format!("{parent}/{}", key.replace('~', "~0").replace('/', "~1"))
}
