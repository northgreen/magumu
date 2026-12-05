//! 显式启动批次共享纯 Schema 编译产物，末个守卫退出时释放缓存。
use crate::{CompiledDefinition, Result, schema::CompiledSchema};
use std::sync::{Arc, Mutex};

use crate::compilation::{MAX_ENTRIES, MAX_SCHEMA_BYTES};

#[derive(Default)]
struct Cache {
    depth: usize,
    bytes: usize,
    entries: Vec<(usize, Arc<CompiledSchema>)>,
}

static CACHE: Mutex<Cache> = Mutex::new(Cache {
    depth: 0,
    bytes: 0,
    entries: Vec::new(),
});

/// 跨线程启动编译批次；只共享完整 Schema 的不可变校验程序。
///
/// 可信入口在来源信任确认后进入，持有到 bootstrap 完成后显式释放。
/// 并发或嵌套守卫共用最多 16 项、8 MiB Schema 源码预算；末个守卫
/// 退出释放全部缓存强引用。配置值、授权和实例校验结果始终逐次处理。
/// 此守卫可跨 await/线程持有，运行阶段应及时 drop。
#[must_use]
pub struct StartupCompilationScope {
    _private: (),
}

impl StartupCompilationScope {
    /// 开始显式启动批次；与现有线程内 CompilationScope 相互独立。
    pub fn enter() -> Self {
        CACHE.lock().expect("startup schema cache poisoned").depth += 1;
        Self { _private: () }
    }
}

impl Drop for StartupCompilationScope {
    fn drop(&mut self) {
        let mut cache = CACHE.lock().expect("startup schema cache poisoned");
        cache.depth -= 1;
        if cache.depth == 0 {
            *cache = Cache::default();
        }
    }
}

impl Cache {
    /// 保留成功检查的纯程序，按 FIFO 同时满足项数与源码字节预算。
    fn insert(&mut self, bytes: usize, schema: Arc<CompiledSchema>) {
        if bytes > MAX_SCHEMA_BYTES {
            return;
        }
        while self.entries.len() >= MAX_ENTRIES
            || self.bytes + bytes > MAX_SCHEMA_BYTES
        {
            let (removed, _) = self.entries.remove(0);
            self.bytes -= removed;
        }
        self.bytes += bytes;
        self.entries.push((bytes, schema));
    }
}

/// 在活批次内串行冷编译，避免多个 blocking worker 重复构建同一程序。
pub(super) fn compile(
    id: &str,
    fingerprint: &str,
    bytes: usize,
    build: impl FnOnce() -> Result<CompiledDefinition>,
) -> Result<CompiledDefinition> {
    let mut cache = CACHE.lock().expect("startup schema cache poisoned");
    if cache.depth == 0 {
        drop(cache);
        return build();
    }
    if let Some((_, schema)) = cache
        .entries
        .iter()
        .find(|(_, schema)| schema.fingerprint == fingerprint)
    {
        return Ok(CompiledDefinition {
            id: id.into(),
            program: schema.clone(),
        });
    }
    let compiled = build()?;
    cache.insert(bytes, compiled.program.clone());
    Ok(compiled)
}

#[cfg(test)]
#[path = "startup_compilation_tests.rs"]
mod tests;
