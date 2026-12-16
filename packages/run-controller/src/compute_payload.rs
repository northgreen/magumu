//! 拥有型计算输入的容量计费；只访问容器结构和分配容量。
use crate::*;
use std::mem::{size_of, size_of_val};

mod context_capacity;
mod message_capacity;
mod neutral_capacity;
mod source_capacity;
#[cfg(test)]
mod tests;

pub(crate) trait Heap {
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
                json_object_nodes(values.len()),
                |bytes, (key, value)| {
                    sum(&[bytes, key.capacity(), value.heap()])
                },
            ),
            Value::Null | Value::Bool(_) | Value::Number(_) => 0,
        }
    }
}

/// 当前标准库B树每节点最多11项，非根节点至少5项。
/// 以最稀疏形态及较大的内部节点计费，正文容量在调用方另行累加。
/// Rust 1.90、64位平台实测叶节点632字节，内部节点另含12个指针。
/// TODO：工具链改变B树布局时同步分配测量和此结构估算。
fn json_object_nodes(entries: usize) -> usize {
    btree_nodes::<String, serde_json::Value>(entries)
}

fn btree_nodes<K, V>(entries: usize) -> usize {
    let slots = 11usize;
    // 使用平台布局计算对齐，32位平台也保留值数组前的填充。
    use std::alloc::Layout;
    let header = Layout::new::<(usize, u16, u16)>();
    let keys = Layout::array::<K>(slots).unwrap();
    let values = Layout::array::<V>(slots).unwrap();
    let leaf_layout = header
        .extend(keys)
        .unwrap()
        .0
        .extend(values)
        .unwrap()
        .0
        .pad_to_align();
    let leaf = leaf_layout.size();
    // 删除最后一项后的空对象可以仍持有叶根，长度无法区分其分配状态。
    if entries < slots {
        return leaf;
    }
    // 根至少1项，其余节点至少5项；删除后的稀疏树同样计入。
    let nodes = 1usize.saturating_add((entries - 1) / 5);
    let edges = Layout::array::<usize>(slots + 1).unwrap();
    let internal = leaf_layout.extend(edges).unwrap().0.pad_to_align().size();
    nodes.saturating_mul(internal)
}
