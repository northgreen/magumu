//! 单行 JSON 容器状态机与有界标量。
use super::{Error, Parser, RecordState, Result, Sink, Token};
use std::io::BufRead;

#[derive(Clone, Copy)]
enum State {
    ObjectFirst,
    ObjectKey,
    Colon,
    ObjectValue,
    ObjectNext,
    ArrayFirst,
    ArrayValue,
    ArrayNext,
}

impl<R: BufRead, S: Sink> Parser<'_, R, S> {
    pub(super) fn record(&mut self) -> Result<RecordState> {
        self.whitespace()?;
        if self.take()? != b'{' {
            return Err(Error::InvalidJson("root must be an object"));
        }
        self.sink.consume(Token::BeginObject)?;
        let mut stack = vec![State::ObjectFirst];
        while let Some(state) = stack.last().copied() {
            self.whitespace()?;
            self.step(state, &mut stack)?;
        }
        self.whitespace()?;
        match self.peek()? {
            Some(b'\n') => {
                self.reader.consume(1);
                self.sink.consume(Token::Raw(b"\n"))?;
                Ok(RecordState::Complete)
            }
            None => Ok(RecordState::Truncated),
            _ => Err(Error::InvalidJson("bytes after root object")),
        }
    }

    fn step(&mut self, state: State, stack: &mut Vec<State>) -> Result<()> {
        match (state, self.peek()?) {
            (State::ObjectFirst | State::ObjectNext, Some(b'}')) => {
                self.close(stack, Token::EndObject)
            }
            (State::ArrayFirst | State::ArrayNext, Some(b']')) => {
                self.close(stack, Token::EndArray)
            }
            (State::ObjectFirst | State::ObjectKey, Some(b'"')) => {
                self.key()?;
                *stack.last_mut().unwrap() = State::Colon;
                Ok(())
            }
            (State::Colon, _) => {
                self.punctuation(b':')?;
                *stack.last_mut().unwrap() = State::ObjectValue;
                Ok(())
            }
            (State::ObjectValue, _) => {
                *stack.last_mut().unwrap() = State::ObjectNext;
                self.value(stack)
            }
            (State::ArrayFirst | State::ArrayValue, _) => {
                *stack.last_mut().unwrap() = State::ArrayNext;
                self.value(stack)
            }
            (State::ObjectNext, Some(b',')) => {
                self.punctuation(b',')?;
                *stack.last_mut().unwrap() = State::ObjectKey;
                Ok(())
            }
            (State::ArrayNext, Some(b',')) => {
                self.punctuation(b',')?;
                *stack.last_mut().unwrap() = State::ArrayValue;
                Ok(())
            }
            _ => Err(Error::InvalidJson("unexpected container token")),
        }
    }

    fn close(
        &mut self,
        stack: &mut Vec<State>,
        token: Token<'_>,
    ) -> Result<()> {
        self.take()?;
        stack.pop();
        self.sink.consume(token)
    }

    fn value(&mut self, stack: &mut Vec<State>) -> Result<()> {
        match self.peek()? {
            Some(b'{') => self.open(stack, State::ObjectFirst),
            Some(b'[') => self.open(stack, State::ArrayFirst),
            Some(b'"') => self.string(),
            Some(b'-' | b'0'..=b'9' | b't' | b'f' | b'n') => self.scalar(),
            _ => Err(Error::InvalidJson("expected JSON value")),
        }
    }

    fn open(&mut self, stack: &mut Vec<State>, state: State) -> Result<()> {
        if stack.len() >= self.limits.depth {
            return Err(Error::Limit("container depth"));
        }
        let byte = self.take()?;
        stack.push(state);
        self.sink.consume(if byte == b'{' {
            Token::BeginObject
        } else {
            Token::BeginArray
        })
    }

    fn scalar(&mut self) -> Result<()> {
        let mut raw = Vec::new();
        loop {
            let bytes = self.reader.fill_buf()?;
            let length = bytes
                .iter()
                .take_while(|byte| {
                    !matches!(
                        byte,
                        b' ' | b'\t' | b'\r' | b'\n' | b',' | b'}' | b']'
                    )
                })
                .count();
            if length == 0 {
                break;
            }
            if length > self.limits.scalar_bytes - raw.len() {
                return Err(Error::Limit("scalar bytes"));
            }
            raw.extend_from_slice(&bytes[..length]);
            self.reader.consume(length);
        }
        if !matches!(raw.as_slice(), b"true" | b"false" | b"null")
            && !number(&raw)
        {
            return Err(Error::InvalidJson("invalid literal or number"));
        }
        self.sink.consume(Token::Scalar(&raw))
    }
}

/// 只检查十进制语法，保留原始精度与指数。
fn number(bytes: &[u8]) -> bool {
    let mut rest = bytes;
    if rest.first() == Some(&b'-') {
        rest = &rest[1..];
    }
    rest = match rest.first() {
        Some(b'0') => &rest[1..],
        Some(b'1'..=b'9') => digits(rest),
        _ => return false,
    };
    if rest.first() == Some(&b'.') {
        let fraction = digits(&rest[1..]);
        if fraction.len() == rest.len() - 1 {
            return false;
        }
        rest = fraction;
    }
    if matches!(rest.first(), Some(b'e' | b'E')) {
        rest = &rest[1..];
        if matches!(rest.first(), Some(b'+' | b'-')) {
            rest = &rest[1..];
        }
        let exponent = digits(rest);
        if exponent.len() == rest.len() {
            return false;
        }
        rest = exponent;
    }
    rest.is_empty()
}

fn digits(bytes: &[u8]) -> &[u8] {
    let length = bytes
        .iter()
        .take_while(|byte| byte.is_ascii_digit())
        .count();
    &bytes[length..]
}
