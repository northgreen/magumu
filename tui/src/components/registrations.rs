//! 附属目录只接受已提交候选；失败清理不覆盖或删除旧注册
#[cfg(test)]
mod tests;
use composition_compat::GuestContext;
use composition_core::{BindingId, Publication};
#[cfg(test)]
use std::cell::RefMut;
use std::{
    cell::{Ref, RefCell},
    collections::BTreeMap,
};

pub(crate) trait OwnedRegistration {
    fn identity(&self) -> BindingId;
}

/// 已发布与候选目录分开持有；Publication可见后同步提升，不跨await借用目录
pub(crate) struct Registrations<K, E> {
    entries: RefCell<BTreeMap<K, E>>,
    pending: RefCell<BTreeMap<K, (Publication, E)>>,
    revision: std::cell::Cell<u64>,
}
impl<K, E> Default for Registrations<K, E> {
    fn default() -> Self {
        Self {
            entries: RefCell::new(BTreeMap::new()),
            pending: RefCell::new(BTreeMap::new()),
            revision: std::cell::Cell::new(0),
        }
    }
}
impl<K, E> From<BTreeMap<K, E>> for Registrations<K, E> {
    fn from(entries: BTreeMap<K, E>) -> Self {
        Self {
            entries: RefCell::new(entries),
            ..Self::default()
        }
    }
}
impl<K: Ord + Clone, E: OwnedRegistration> Registrations<K, E> {
    fn publish_ready(&self) {
        let ready = self
            .pending
            .borrow()
            .iter()
            .filter(|(_, (publication, _))| publication.is_visible())
            .map(|(key, _)| key.clone())
            .collect::<Vec<_>>();
        for key in ready {
            let (_, entry) =
                self.pending.borrow_mut().remove(&key).expect("待发布注册");
            self.entries.borrow_mut().insert(key, entry);
            self.revision.set(self.revision.get().wrapping_add(1));
        }
    }
    /// 先提升已可见候选，再借用全局目录；未提交候选不暴露给旧消费者
    pub fn borrow(&self) -> Ref<'_, BTreeMap<K, E>> {
        self.publish_ready();
        self.entries.borrow()
    }
    /// 同步提升后的目录版本，供宿主失效派生快照
    pub fn revision(&self) -> u64 {
        self.publish_ready();
        self.revision.get()
    }
    #[cfg(test)]
    pub fn borrow_mut(&self) -> RefMut<'_, BTreeMap<K, E>> {
        self.publish_ready();
        self.entries.borrow_mut()
    }
    /// 只有未发布且明确替换当前owner的Publication能占用同键，不凭名称覆盖
    pub fn can_replace(&self, key: &K, caller: &GuestContext) -> bool {
        let Some(publication) = caller.view().publication() else {
            return false;
        };
        !publication.is_visible()
            && self
                .borrow()
                .get(key)
                .is_some_and(|entry| publication.replaces(entry.identity()))
    }
    /// 优先读取该owner自己的候选；其他owner仍只能看到已发布目录
    pub fn owned(&self, key: &K, owner: BindingId) -> Option<E>
    where
        E: Clone,
    {
        self.publish_ready();
        if let Some((_, entry)) = self.pending.borrow().get(key)
            && entry.identity() == owner
        {
            return Some(entry.clone());
        }
        self.entries
            .borrow()
            .get(key)
            .filter(|entry| entry.identity() == owner)
            .cloned()
    }
    /// 返回同owner已发布与待发布注册的合并快照，供候选校验自己的附属能力
    pub fn owned_entries(&self, owner: BindingId) -> BTreeMap<K, E>
    where
        E: Clone,
    {
        self.publish_ready();
        let mut entries = self
            .entries
            .borrow()
            .iter()
            .filter(|(_, entry)| entry.identity() == owner)
            .map(|(key, entry)| (key.clone(), entry.clone()))
            .collect::<BTreeMap<_, _>>();
        entries.extend(
            self.pending
                .borrow()
                .iter()
                .filter(|(_, (_, entry))| entry.identity() == owner)
                .map(|(key, (_, entry))| (key.clone(), entry.clone())),
        );
        entries
    }
    /// 按调用者Publication路由到候选或可见目录；容量/重复候选冲突显式拒绝
    pub fn insert(
        &self,
        key: K,
        entry: E,
        caller: &GuestContext,
    ) -> composition_compat::Result<()> {
        self.publish_ready();
        if self.entries.borrow().len() + self.pending.borrow().len() >= 256
            || self.pending.borrow().contains_key(&key)
        {
            return Err(composition_compat::Error::InvalidOperation(
                "目录已满或候选重复注册".into(),
            ));
        }
        if let Some(publication) = caller.view().publication()
            && !publication.is_visible()
        {
            self.pending.borrow_mut().insert(key, (publication, entry));
        } else {
            self.entries.borrow_mut().insert(key, entry);
        }
        Ok(())
    }
    /// 同一owner重新附着资源保持目录位置；不能越过另一owner的候选或已发布注册。
    pub fn replace_owned(&self, key: &K, entry: E) -> bool {
        self.publish_ready();
        if let Some((_, previous)) = self.pending.borrow_mut().get_mut(key)
            && previous.identity() == entry.identity()
        {
            *previous = entry;
            return true;
        }
        if let Some(previous) = self.entries.borrow_mut().get_mut(key)
            && previous.identity() == entry.identity()
        {
            *previous = entry;
            self.revision.set(self.revision.get().wrapping_add(1));
            return true;
        }
        false
    }
    /// 精确删除原owner注册，返回是否删除可见项；旧undo不能移除新owner的同键
    pub fn remove_owned(&self, key: &K, owner: BindingId) -> bool {
        // 先发布后比较：旧undo不能抹掉刚切换的新注册。
        self.publish_ready();
        if self
            .pending
            .borrow()
            .get(key)
            .is_some_and(|(_, entry)| entry.identity() == owner)
        {
            self.pending.borrow_mut().remove(key);
        }
        if self
            .entries
            .borrow()
            .get(key)
            .is_some_and(|entry| entry.identity() == owner)
        {
            self.entries.borrow_mut().remove(key);
            return true;
        }
        false
    }
    /// 仅丢弃该owner仍未发布的候选，不触碰已发布替换项
    pub fn discard_pending(&self, key: &K, owner: BindingId) {
        self.publish_ready();
        if self
            .pending
            .borrow()
            .get(key)
            .is_some_and(|(_, entry)| entry.identity() == owner)
        {
            self.pending.borrow_mut().remove(key);
        }
    }
}
