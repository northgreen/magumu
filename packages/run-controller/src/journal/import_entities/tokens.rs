//! Token 的路径、leaf 生命周期与原始字节转发。
use super::stream::Token;
use super::{
    Frame, Result, Route, Router, Started, io,
    routes::{self, Action},
};

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Object,
    Array,
    String,
    Scalar,
}

impl Router<'_, '_> {
    pub(super) fn token(&mut self, token: Token<'_>) -> Result<()> {
        match token {
            Token::BeginObject => self.open(Kind::Object),
            Token::BeginArray => self.open(Kind::Array),
            Token::EndObject => self.close(b"}"),
            Token::EndArray => self.close(b"]"),
            Token::Key { decoded, raw } => self.key(decoded, raw),
            Token::StringStart => {
                let started = self.start(Kind::String, None)?;
                self.raw(b"\"")?;
                self.string = Some(started);
                Ok(())
            }
            Token::StringChunk(bytes) | Token::Raw(bytes) => self.raw(bytes),
            Token::StringEnd => {
                self.raw(b"\"")?;
                let started = self
                    .string
                    .take()
                    .ok_or_else(|| io("string end without start"))?;
                self.finish_value(started)
            }
            Token::Scalar(bytes) => {
                let started = self.start(Kind::Scalar, Some(bytes))?;
                self.raw(bytes)?;
                self.finish_value(started)
            }
        }
    }

    fn raw(&mut self, bytes: &[u8]) -> Result<()> {
        if self.writing {
            self.sink.raw(bytes)?;
        }
        Ok(())
    }

    fn key(&mut self, decoded: &str, raw: &[u8]) -> Result<()> {
        self.sink.unique(&self.path, decoded)?;
        let frame = self
            .stack
            .last_mut()
            .ok_or_else(|| io("key outside root"))?;
        if let Some(index) = routes::fields(&frame.route)
            .iter()
            .position(|field| *field == decoded)
        {
            frame.seen |= 1 << index;
        }
        frame.pending = Some(decoded.into());
        if self.writing {
            self.sink.raw(b"\"")?;
            self.sink.raw(raw)?;
            self.sink.raw(b"\"")?;
        }
        Ok(())
    }

    fn open(&mut self, kind: Kind) -> Result<()> {
        let started = self.start(kind, None)?;
        self.raw(if kind == Kind::Object { b"{" } else { b"[" })?;
        self.stack.push(Frame {
            route: started.route,
            object: kind == Kind::Object,
            pending: None,
            ordinal: 0,
            seen: 0,
            path_base: started.path_base,
            leaf_root: started.leaf_root,
        });
        Ok(())
    }

    fn close(&mut self, closing: &[u8]) -> Result<()> {
        self.raw(closing)?;
        let frame = self.stack.pop().ok_or_else(|| io("unexpected close"))?;
        if frame.leaf_root {
            self.sink.end()?;
            self.writing = false;
        }
        self.defaults(&frame)?;
        self.path.truncate(frame.path_base);
        Ok(())
    }

    fn finish_value(&mut self, started: Started) -> Result<()> {
        if started.leaf_root {
            self.sink.end()?;
            self.writing = false;
        }
        self.path.truncate(started.path_base);
        Ok(())
    }

    fn start(&mut self, kind: Kind, scalar: Option<&[u8]>) -> Result<Started> {
        let path_base = self.path.len();
        let action = if let Some(frame) = self.stack.last_mut() {
            let key = if frame.object {
                frame
                    .pending
                    .take()
                    .ok_or_else(|| io("value without key"))?
            } else {
                frame.ordinal.to_string()
            };
            let action = routes::action(&frame.route, &key, frame.ordinal)?;
            frame.ordinal = frame
                .ordinal
                .checked_add(1)
                .ok_or_else(|| io("array ordinal overflow"))?;
            pointer(&mut self.path, &key);
            action
        } else {
            Action::Object(Route::Root)
        };
        let (route, leaf_root) = self.apply(action, kind, scalar)?;
        Ok(Started {
            route,
            path_base,
            leaf_root,
        })
    }

    fn apply(
        &mut self,
        action: Action,
        kind: Kind,
        scalar: Option<&[u8]>,
    ) -> Result<(Route, bool)> {
        let route = match action {
            Action::Object(route) if kind == Kind::Object => route,
            Action::Array(route) if kind == Kind::Array => route,
            Action::Inline(route) => route,
            Action::Leaf(namespace, owner, key) => {
                self.sink.begin(&namespace, &owner, &key)?;
                self.writing = true;
                return Ok((Route::Opaque, true));
            }
            Action::Head(sequence) if kind == Kind::Scalar => {
                let value = unsigned(scalar)?;
                if sequence {
                    self.sequence = Some(value);
                } else {
                    self.next_id = Some(value);
                }
                Route::Skip
            }
            Action::SessionId(owner) if kind == Kind::Scalar => {
                self.sink.put("sessions", "", &owner, &unsigned(scalar)?)?;
                Route::Skip
            }
            Action::RunId(owner) if kind == Kind::Scalar => {
                let value = unsigned(scalar)?;
                self.sink.put("runs", "", &owner, &value)?;
                self.sink.put("run", &owner, "id", &value)?;
                Route::Skip
            }
            Action::Materialized(owner) if kind == Kind::Object => {
                self.sink.put("recovery", &owner, "materialized", &true)?;
                Route::Materialized(owner)
            }
            Action::Materialized(owner) if scalar == Some(b"null") => {
                self.sink.put("recovery", &owner, "materialized", &false)?;
                Route::Skip
            }
            _ => return Err(io("unexpected field shape")),
        };
        Ok((route, false))
    }
}

/// JSON Pointer 转义令键中的斜杠与波浪号保持独立身份。
fn pointer(path: &mut String, key: &str) {
    path.push('/');
    for character in key.chars() {
        match character {
            '~' => path.push_str("~0"),
            '/' => path.push_str("~1"),
            _ => path.push(character),
        }
    }
}

fn unsigned(bytes: Option<&[u8]>) -> Result<u64> {
    let bytes = bytes.ok_or_else(|| io("expected unsigned integer"))?;
    if bytes.is_empty() || !bytes.iter().all(u8::is_ascii_digit) {
        return Err(io("expected unsigned integer"));
    }
    std::str::from_utf8(bytes).map_err(io)?.parse().map_err(io)
}
