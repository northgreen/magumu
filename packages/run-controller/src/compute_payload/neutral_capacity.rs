//! 中立轮次返回数据的拥有型容量，服务能力由原core租约保活。
use super::*;
use composition_compat::Data;
use magumu_agent::{self as k, content as c, model as m};

impl<T: Heap> Heap for Box<T> {
    fn heap(&self) -> usize {
        size_of::<T>().saturating_add((**self).heap())
    }
}
impl Heap for Box<str> {
    fn heap(&self) -> usize {
        self.len()
    }
}
impl<T: Heap, E: Heap> Heap for std::result::Result<T, E> {
    fn heap(&self) -> usize {
        match self {
            Ok(value) => value.heap(),
            Err(error) => error.heap(),
        }
    }
}
impl Heap for k::NextTurn {
    fn heap(&self) -> usize {
        match self {
            Self::Request(turn) => turn.heap(),
            Self::Finish => 0,
        }
    }
}
fields!(k::PreparedTurn, request, tools);
fields!(k::ToolBinding, definition, generation);
fields!(m::Request, id, messages, tools, thinking, cache_key);
fields!(m::ToolDefinition, name, description, input_schema);
fields!(m::Finish, raw_reason);
fields!(m::Replay, domain, value);
fields!(
    c::Message,
    role,
    text,
    content,
    calls,
    replies,
    finish,
    replay
);
fields!(c::Call, id, tool, arguments);
fields!(c::ToolReply, invocation, output);
fields!(c::ToolOutput, value, content);
fields!(c::ImageRef, digest, mime, source);
fields!(
    k::CallFailure,
    invocation,
    kind,
    domain,
    code,
    message,
    payload
);

impl Heap for k::InvocationId {
    fn heap(&self) -> usize {
        self.0.capacity()
    }
}
impl Heap for k::FailureKind {
    fn heap(&self) -> usize {
        if let Self::Timeout { phase } = self {
            phase.capacity()
        } else {
            0
        }
    }
}
impl Heap for m::Thinking {
    fn heap(&self) -> usize {
        if let Self::Level(level) = self {
            level.capacity()
        } else {
            0
        }
    }
}
impl Heap for c::ContentBlock {
    fn heap(&self) -> usize {
        match self {
            Self::Text(text) | Self::Reasoning(text) => text.capacity(),
            Self::Image(image) => image.heap(),
            Self::Data(value) => value.heap(),
        }
    }
}
impl Heap for Data {
    fn heap(&self) -> usize {
        match self {
            Self::String(text) => text.capacity(),
            Self::Bytes(bytes) => bytes.capacity(),
            Self::List(values) => values.heap(),
            Self::Map(values) => values.iter().fold(
                btree_nodes::<String, Data>(values.len()),
                |bytes, (key, value)| {
                    sum(&[bytes, key.capacity(), value.heap()])
                },
            ),
            Self::Null
            | Self::Bool(_)
            | Self::Integer(_)
            | Self::Unsigned(_)
            | Self::Float(_) => 0,
        }
    }
}
