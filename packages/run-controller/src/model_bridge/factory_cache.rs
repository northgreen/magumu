//! 仅管理连接注册缓存；逐出释放缓存引用，活动代理继续持有原工厂。
use composition_compat::{Error, Result};
use std::collections::BTreeMap;

/// 每个内置Adapter最多缓存的连接身份数；工作域条目归各连接池所有。
pub const FACTORY_CACHE_CAPACITY: usize = 256;
/// 连接Key拥有型容量与注册条目元数据的总预算，单位字节。
///
/// HTTP池及活跃代理由原执行域生命周期管理，独立于此注册缓存预算。
pub const FACTORY_CACHE_BYTES: usize = 16 * 1024 * 1024;

pub(crate) trait CacheKey: Clone + Ord {
    fn owned_bytes(&self) -> usize;
}
pub(crate) trait Pending {
    fn pending(&self) -> bool;
}
struct Entry<V> {
    value: V,
    bytes: usize,
    touched: u64,
}
pub(crate) struct FactoryCache<K, V> {
    entries: BTreeMap<K, Entry<V>>,
    bytes: usize,
    clock: u64,
    capacity: usize,
    byte_limit: usize,
}
impl<K, V> Default for FactoryCache<K, V> {
    fn default() -> Self {
        Self::new(FACTORY_CACHE_CAPACITY, FACTORY_CACHE_BYTES)
    }
}
impl<K, V> FactoryCache<K, V> {
    pub(crate) fn new(capacity: usize, byte_limit: usize) -> Self {
        Self {
            entries: BTreeMap::new(),
            bytes: 0,
            clock: 0,
            capacity,
            byte_limit,
        }
    }
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }
}
impl<K: CacheKey, V: Clone + Pending> FactoryCache<K, V> {
    pub(crate) fn get_or_insert(
        &mut self,
        key: K,
        create: impl FnOnce() -> V,
    ) -> Result<V> {
        self.clock = self.clock.checked_add(1).ok_or(Error::Busy)?;
        if let Some(entry) = self.entries.get_mut(&key) {
            entry.touched = self.clock;
            return Ok(entry.value.clone());
        }
        // 三个机器字覆盖树节点索引/分配头；Key堆容量由类型自身精确申报。
        let bytes = key.owned_bytes().saturating_add(
            std::mem::size_of::<Entry<V>>() + 3 * std::mem::size_of::<usize>(),
        );
        if self.capacity == 0 || bytes > self.byte_limit {
            return Err(Error::Busy);
        }
        while self.entries.len() >= self.capacity
            || self.bytes > self.byte_limit - bytes
        {
            let oldest = self
                .entries
                .iter()
                .filter(|(_, entry)| !entry.value.pending())
                .min_by_key(|(_, entry)| entry.touched)
                .map(|(key, _)| key.clone());
            let oldest = oldest.ok_or(Error::Busy)?;
            let entry = self
                .entries
                .remove(&oldest)
                .expect("选中的缓存条目仍在注册表");
            self.bytes -= entry.bytes;
        }
        let value = create();
        self.entries.insert(
            key,
            Entry {
                value: value.clone(),
                bytes,
                touched: self.clock,
            },
        );
        self.bytes += bytes;
        Ok(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use std::{cell::Cell, rc::Rc};
    impl CacheKey for String {
        fn owned_bytes(&self) -> usize {
            std::mem::size_of::<Self>() + self.capacity()
        }
    }
    #[derive(Clone)]
    struct Value(Rc<Cell<bool>>);
    impl Pending for Value {
        fn pending(&self) -> bool {
            self.0.get()
        }
    }
    proptest! {
        #![proptest_config(ProptestConfig::with_cases(32))]
        #[test]
        fn repeated_keys_and_lru_stay_bounded(capacity in 1usize..16, keys in prop::collection::vec(0usize..32, 1..128)) {
            let mut cache = FactoryCache::new(capacity, 4096);
            let created = Cell::new(0usize);
            for key in keys {
                let key = key.to_string();
                let before = created.get();
                let first = cache.get_or_insert(key.clone(), || {
                    created.set(created.get() + 1); Value(Rc::new(Cell::new(false)))
                }).unwrap();
                let same = cache.get_or_insert(key, || panic!("重复键须复用原条目")).unwrap();
                prop_assert!(Rc::ptr_eq(&first.0, &same.0));
                prop_assert!(created.get() <= before + 1);
                prop_assert!(cache.len() <= capacity);
                prop_assert!(cache.bytes <= 4096);
            }
        }
        #[test]
        fn pending_entries_reject_new_keys_and_keep_dedup(capacity in 1usize..16) {
            let mut cache = FactoryCache::new(capacity, 4096);
            let mut held = Vec::new();
            for key in 0..capacity {
                held.push(cache.get_or_insert(key.to_string(), || Value(Rc::new(Cell::new(true)))).unwrap());
            }
            prop_assert!(matches!(cache.get_or_insert("overflow".into(), || panic!("预算拒绝应先于创建")), Err(Error::Busy)));
            let same = cache.get_or_insert("0".into(), || panic!("pending须保留去重")).unwrap();
            prop_assert!(Rc::ptr_eq(&same.0, &held[0].0));
            held[0].0.set(false);
            cache.get_or_insert("overflow".into(), || Value(Rc::new(Cell::new(false)))).unwrap();
            prop_assert_eq!(cache.len(), capacity);
            prop_assert!(cache.bytes <= 4096);
        }
    }
    #[test]
    fn owned_key_capacity_is_charged_before_creation() {
        let mut cache: FactoryCache<String, Value> = FactoryCache::new(4, 1024);
        let mut key = String::with_capacity(2048);
        key.push('a');
        assert!(matches!(
            cache.get_or_insert(key, || panic!("超额Key应先拒绝")),
            Err(Error::Busy)
        ));
        assert_eq!(cache.len(), 0);
        assert_eq!(cache.bytes, 0);
    }
}
