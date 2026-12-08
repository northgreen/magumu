//! 由调用方圈定的短期编译缓存；作用域结束释放强引用，运行时没有驻留表。
use crate::CompiledDefinition;
use std::{cell::RefCell, marker::PhantomData, rc::Rc};

pub(super) const MAX_ENTRIES: usize = 16;
pub(super) const MAX_SCHEMA_BYTES: usize = 8 * 1024 * 1024;

#[derive(Default)]
struct Cache {
    depth: usize,
    bytes: usize,
    entries: Vec<(usize, CompiledDefinition)>,
}
thread_local! {
    static CACHE: RefCell<Cache> = RefCell::new(Cache::default());
}

/// 同线程同步配置装配的短期复用边界；最后一层退出时释放所有缓存。
///
/// 缓存键包含定义身份及完整 Schema 指纹，包含文档、目录 enum 和 examples。
/// 此守卫应限于配置读取/编译阶段，避免跨业务 await 长期持有。
#[must_use]
pub struct CompilationScope {
    _local: PhantomData<Rc<()>>,
}
impl CompilationScope {
    /// 进入编译批次，嵌套读取复用外层预算。
    pub fn enter() -> Self {
        CACHE.with(|cache| cache.borrow_mut().depth += 1);
        Self {
            _local: PhantomData,
        }
    }
}
impl Drop for CompilationScope {
    fn drop(&mut self) {
        CACHE.with(|cache| {
            let mut cache = cache.borrow_mut();
            cache.depth -= 1;
            if cache.depth == 0 {
                *cache = Cache::default();
            }
        });
    }
}

pub(super) fn find(id: &str, fingerprint: &str) -> Option<CompiledDefinition> {
    CACHE.with(|cache| {
        let cache = cache.borrow();
        cache.entries.iter().find_map(|(_, entry)| {
            (entry.id() == id && entry.fingerprint() == fingerprint)
                .then(|| entry.clone())
        })
    })
}
pub(super) fn insert(bytes: usize, definition: &CompiledDefinition) {
    CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if cache.depth == 0 || bytes > MAX_SCHEMA_BYTES {
            return;
        }
        while cache.entries.len() >= MAX_ENTRIES
            || cache.bytes + bytes > MAX_SCHEMA_BYTES
        {
            let (bytes, _) = cache.entries.remove(0);
            cache.bytes -= bytes;
        }
        cache.bytes += bytes;
        cache.entries.push((bytes, definition.clone()));
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Definition;

    #[test]
    fn cache_lifetime_ends_with_outermost_scope() {
        let definition = Definition::new(
            "scoped",
            serde_json::json!({"description": "值", "type": "string"}),
        )
        .unwrap();
        let scope = CompilationScope::enter();
        let compiled = definition.compile().unwrap();
        assert!(find("scoped", compiled.fingerprint()).is_some());
        drop(CompilationScope::enter());
        assert!(find("scoped", compiled.fingerprint()).is_some());
        drop(scope);
        assert!(find("scoped", compiled.fingerprint()).is_none());
    }
}
