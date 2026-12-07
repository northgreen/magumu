//! 请求消息、Schema和默认规则的拥有型容量。
use super::*;
use magumu_tools_provider::permission::{
    Condition, Field, FieldTest, Rule, Scalar,
};

fields!(
    Message, blocks, replay, finish, role, content, calls, call_id
);
fields!(ToolCall, id, name, arguments);
fields!(ModelFinish, raw_reason);
fields!(ModelReplay, domain, items, summary);
fields!(ImageRef, digest, mime, source);
fields!(ToolSpec, default_policy, name, description, input, output);
fields!(Rule, id, tool, condition);
fields!(Field, path, test);

impl Heap for ContentBlock {
    fn heap(&self) -> usize {
        match self {
            Self::Text { text } => text.capacity(),
            Self::Image { image } => image.heap(),
        }
    }
}
impl Heap for Condition {
    fn heap(&self) -> usize {
        match self {
            Self::All(fields) | Self::Any(fields) => fields.heap(),
        }
    }
}
impl Heap for FieldTest {
    fn heap(&self) -> usize {
        match self {
            Self::Eq(value) => value.heap(),
            Self::Enum(values) => values.heap(),
            Self::Regex(value) => value.capacity(),
            Self::Missing | Self::Null => 0,
        }
    }
}
impl Heap for Scalar {
    fn heap(&self) -> usize {
        match self {
            Self::String(value) => value.capacity(),
            Self::Null
            | Self::Boolean(_)
            | Self::Integer(_)
            | Self::Unsigned(_)
            | Self::Number(_) => 0,
        }
    }
}
