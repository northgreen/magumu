//! 拥有型计算输入的容量计费；只访问容器结构和分配容量。
use crate::*;
use std::mem::{size_of, size_of_val};

mod context_capacity;
mod message_capacity;
mod neutral_capacity;
#[cfg(test)]
mod tests;

pub(super) trait Heap {
    fn heap(&self) -> usize;
}
pub(crate) fn capacity<T: Heap>(value: &T) -> usize {
    size_of_val(value).saturating_add(value.heap())
}
pub(super) fn sum(values: &[usize]) -> usize {
    values
        .iter()
        .fold(0usize, |sum, value| sum.saturating_add(*value))
}
impl Heap for String {
    fn heap(&self) -> usize {
        self.capacity()
    }
}
impl<T: Heap> Heap for Vec<T> {
    fn heap(&self) -> usize {
        self.iter().fold(
            self.capacity().saturating_mul(size_of::<T>()),
            |bytes, value| bytes.saturating_add(value.heap()),
        )
    }
}
impl<T: Heap> Heap for Option<T> {
    fn heap(&self) -> usize {
        self.as_ref().map_or(0, Heap::heap)
    }
}
impl Heap for u64 {
    fn heap(&self) -> usize {
        0
    }
}

macro_rules! fields {
    ($ty:ty, $($field:ident),+ $(,)?) => {
        impl Heap for $ty {
            fn heap(&self) -> usize {
                sum(&[$(self.$field.heap()),+])
            }
        }
    };
}
pub(super) use fields;

fields!(ModelRequest, audit, cache_key, messages, tools);
fields!(network_audit::Correlation, project);
fields!(Session, recovery, messages, summaries);
fields!(Summary, text, generator);
fields!(InstructionSection, source, digest, text);
fields!(
    PromptInstructions,
    host,
    model,
    runtime,
    global,
    project,
    role,
    append,
    skills
);
fields!(
    runtime_prompt::RuntimePrompt,
    time,
    workspace,
    language,
    model,
    provider,
    tools
);
fields!(
    instructions::InstructionSource,
    path,
    canonical_path,
    scope,
    status,
    digest
);

impl Heap for components::context::Projection {
    fn heap(&self) -> usize {
        let path = match &self.workspace {
            protocol::PathValue::Unix { bytes } => bytes.0.capacity(),
            protocol::PathValue::Windows { units } => {
                units.capacity().saturating_mul(size_of::<u16>())
            }
        };
        sum(&[
            path,
            self.role.heap(),
            self.session.heap(),
            self.system.heap(),
            self.live.heap(),
            self.tools.heap(),
            self.model.heap(),
        ])
    }
}

impl Heap for serde_json::Value {
    fn heap(&self) -> usize {
        use serde_json::Value;
        match self {
            Value::String(text) => text.capacity(),
            Value::Array(values) => values.heap(),
            Value::Object(values) => values.iter().fold(
                // 每项预留完整B树节点，含键值和链接；也覆盖稀疏节点。
                values.len().saturating_mul(1024),
                |bytes, (key, value)| {
                    sum(&[bytes, key.capacity(), value.heap()])
                },
            ),
            Value::Null | Value::Bool(_) | Value::Number(_) => 0,
        }
    }
}
