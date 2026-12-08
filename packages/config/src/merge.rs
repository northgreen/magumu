//! 文件层合成只使用Schema的结构信息；类型选择分支整体替换，不混合不同分支的字段。
use serde_json::Value;
use std::sync::Arc;

/// 已编译Schema的合成策略；不读取文件、不填默认值，也不代替最终实例校验。
/// 普通对象逐键合成，数组和标量整体替换，oneOf/anyOf选择值同样整体替换。
#[derive(Clone)]
pub struct MergePolicy {
    pub(crate) schema: Arc<Value>,
}
impl MergePolicy {
    /// 指定JSON Pointer是否对应一个不可拆分的选择值。
    /// 路径必须是已经转义的实例路径；未知字段仍由最终Schema校验拒绝。
    pub fn is_atomic(&self, pointer: &str) -> bool {
        let segments = pointer
            .split('/')
            .skip(1)
            .map(|segment| segment.replace("~1", "/").replace("~0", "~"))
            .collect::<Vec<_>>();
        self.atomic_path(&self.schema, &segments, 0, &mut 65536)
    }
    fn atomic_path(
        &self,
        schema: &Value,
        segments: &[String],
        depth: usize,
        remaining: &mut usize,
    ) -> bool {
        if depth > 64 || *remaining == 0 {
            return false;
        }
        *remaining -= 1;
        let Some(schema) = self.resolve(schema) else {
            return false;
        };
        if let Some((segment, tail)) = segments.split_first() {
            let child = schema
                .get("properties")
                .and_then(|map| map.get(segment))
                .or_else(|| {
                    schema
                        .get("additionalProperties")
                        .filter(|node| node.is_object())
                });
            if child.is_some_and(|child| {
                self.atomic_path(child, tail, depth + 1, remaining)
            }) {
                return true;
            }
        } else if schema.get("oneOf").is_some() || schema.get("anyOf").is_some()
        {
            return true;
        }
        // allOf可能同时包含引用与额外约束，不能因此把选择分支误当成普通Map。
        schema
            .get("allOf")
            .and_then(Value::as_array)
            .is_some_and(|branches| {
                branches.iter().any(|branch| {
                    self.atomic_path(branch, segments, depth + 1, remaining)
                })
            })
    }
    /// 合成一个文件层；显式null不会被当成缺省值或自动恢复成默认值。
    pub fn merge(&self, base: &mut Value, layer: Value) {
        self.merge_at(base, layer, "");
    }
    fn merge_at(&self, base: &mut Value, layer: Value, pointer: &str) {
        if self.is_atomic(pointer) {
            *base = layer;
            return;
        }
        if let (Some(base), Some(layer)) =
            (base.as_object_mut(), layer.as_object())
        {
            for (key, value) in layer {
                let segment = key.replace('~', "~0").replace('/', "~1");
                self.merge_at(
                    base.entry(key).or_insert(Value::Null),
                    value.clone(),
                    &format!("{pointer}/{segment}"),
                );
            }
        } else {
            *base = layer;
        }
    }
    fn resolve<'a>(&'a self, mut schema: &'a Value) -> Option<&'a Value> {
        // 编译入口已拒绝远程/悬空引用；预算同时防止递归别名在来源跟踪时无限展开。
        for _ in 0..64 {
            if let Some(reference) = schema.get("$ref").and_then(Value::as_str)
            {
                schema = self.schema.pointer(reference.strip_prefix('#')?)?;
            } else if let Some(branches) =
                schema.get("allOf").and_then(Value::as_array)
                && branches.len() == 1
                && schema.get("properties").is_none()
                && schema.get("additionalProperties").is_none()
                && schema.get("oneOf").is_none()
                && schema.get("anyOf").is_none()
            {
                // Draft07派生器用单元素allOf给$ref附加说明和default；它不改变结构。
                schema = &branches[0];
            } else {
                return Some(schema);
            }
        }
        None
    }
}
