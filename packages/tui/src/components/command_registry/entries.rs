//! 命令专用的同步批次发布；候选仍绑定core Publication。
use super::{Entry, foreign};
use composition_compat::GuestContext;
use composition_core::{BindingId, Publication};
use std::{
    cell::{Ref, RefCell},
    collections::BTreeMap,
};

#[derive(Default)]
pub(super) struct Entries {
    visible: RefCell<BTreeMap<String, Entry>>,
    pending: RefCell<BTreeMap<String, (Publication, Entry)>>,
}
impl From<BTreeMap<String, Entry>> for Entries {
    fn from(entries: BTreeMap<String, Entry>) -> Self {
        Self {
            visible: RefCell::new(entries),
            ..Self::default()
        }
    }
}
impl Entries {
    fn publish_ready(&self) {
        let ready = self
            .pending
            .borrow()
            .iter()
            .filter(|(_, (publication, _))| publication.is_visible())
            .map(|(name, _)| name.clone())
            .collect::<Vec<_>>();
        for name in ready {
            let (_, entry) =
                self.pending.borrow_mut().remove(&name).expect("待发布命令");
            self.visible.borrow_mut().insert(name, entry);
        }
    }
    pub(super) fn borrow(&self) -> Ref<'_, BTreeMap<String, Entry>> {
        self.publish_ready();
        self.visible.borrow()
    }
    pub(super) fn all(&self) -> Vec<Entry> {
        self.publish_ready();
        self.visible
            .borrow()
            .values()
            .cloned()
            .chain(
                self.pending
                    .borrow()
                    .values()
                    .map(|(_, entry)| entry.clone()),
            )
            .collect()
    }
    #[cfg(test)]
    pub(super) fn borrow_mut(
        &self,
    ) -> std::cell::RefMut<'_, BTreeMap<String, Entry>> {
        self.publish_ready();
        self.visible.borrow_mut()
    }
    pub(super) fn can_replace(
        &self,
        name: &str,
        caller: &GuestContext,
    ) -> bool {
        caller.view().publication().is_some_and(|publication| {
            !publication.is_visible()
                && self.borrow().get(name).is_some_and(|entry| {
                    publication.replaces(entry.owner.identity())
                })
        })
    }
    pub(super) fn insert_batch(
        &self,
        entries: Vec<Entry>,
        caller: &GuestContext,
    ) -> composition_compat::Result<()> {
        self.publish_ready();
        let pending = self.pending.borrow();
        if self.visible.borrow().len() + pending.len() + entries.len() > 256 {
            return Err(foreign("命令目录最多256项"));
        }
        if entries
            .iter()
            .any(|entry| pending.contains_key(&entry.spec.name))
        {
            return Err(foreign("候选重复注册"));
        }
        drop(pending);
        // 此后无await、无可失败步骤；每项均在本次调用内一起发布。
        if let Some(publication) = caller.view().publication()
            && !publication.is_visible()
        {
            self.pending.borrow_mut().extend(entries.into_iter().map(
                |entry| (entry.spec.name.clone(), (publication.clone(), entry)),
            ));
        } else {
            self.visible.borrow_mut().extend(
                entries
                    .into_iter()
                    .map(|entry| (entry.spec.name.clone(), entry)),
            );
        }
        Ok(())
    }
    pub(super) fn remove_owned(&self, name: &str, owner: BindingId) -> bool {
        self.remove_matching(name, owner, None)
    }
    pub(super) fn remove_generation(
        &self,
        name: &str,
        owner: BindingId,
        generation: u64,
    ) -> bool {
        self.remove_matching(name, owner, Some(generation))
    }
    fn remove_matching(
        &self,
        name: &str,
        owner: BindingId,
        generation: Option<u64>,
    ) -> bool {
        self.publish_ready();
        let matches = |entry: &Entry| {
            entry.owner.identity() == owner
                && generation.is_none_or(|value| entry.spec.generation == value)
        };
        if self
            .pending
            .borrow()
            .get(name)
            .is_some_and(|(_, entry)| matches(entry))
        {
            self.pending.borrow_mut().remove(name);
        }
        if self.visible.borrow().get(name).is_some_and(matches) {
            self.visible.borrow_mut().remove(name);
            return true;
        }
        false
    }
}
