use super::accounting::HeapSize;
use super::requests::Key;
use super::{Area, PageId};
use std::mem::size_of;

pub(super) struct Node<T> {
    pub(super) id: PageId,
    pub(super) key: Key,
    pub(super) value: T,
    pub(super) pinned: bool,
    touched: u64,
    charge: usize,
    next: Option<Box<Node<T>>>,
}

pub(super) struct Store<T> {
    head: Option<Box<Node<T>>>,
    bytes: usize,
    len: usize,
    clock: u64,
}

impl<T> Default for Store<T> {
    fn default() -> Self {
        Self {
            head: None,
            bytes: 0,
            len: 0,
            clock: 0,
        }
    }
}

impl<T> Store<T> {
    pub(super) fn bytes(&self) -> usize {
        self.bytes
    }
    pub(super) fn len(&self) -> usize {
        self.len
    }

    pub(super) fn find(&mut self, key: Key, visible: bool) -> Option<PageId> {
        self.clock = self.clock.saturating_add(1);
        let clock = self.clock;
        let mut entry = self.head.as_deref_mut();
        while let Some(node) = entry {
            if node.key == key {
                node.touched = clock;
                node.pinned |= visible;
                return Some(node.id);
            }
            entry = node.next.as_deref_mut();
        }
        None
    }

    pub(super) fn get(&self, id: PageId) -> Option<&T> {
        self.entries()
            .find(|node| node.id == id)
            .map(|node| &node.value)
    }

    pub(super) fn key(&self, id: PageId) -> Option<Key> {
        self.entries()
            .find(|node| node.id == id)
            .map(|node| node.key)
    }

    pub(super) fn find_value(
        &self,
        predicate: impl Fn(&T) -> bool,
    ) -> Option<&T> {
        self.entries()
            .map(|node| &node.value)
            .find(|value| predicate(value))
    }

    pub(super) fn pinned_bytes(&self) -> usize {
        self.entries()
            .filter(|node| node.pinned)
            .map(|n| n.charge)
            .sum()
    }

    pub(super) fn set_visible(&mut self, ids: &[PageId]) {
        let mut entry = self.head.as_deref_mut();
        while let Some(node) = entry {
            node.pinned = ids.contains(&node.id);
            entry = node.next.as_deref_mut();
        }
    }

    pub(super) fn evict_oldest(&mut self) -> bool {
        let id = self
            .entries()
            .filter(|node| !node.pinned)
            .min_by_key(|node| node.touched)
            .map(|node| node.id);
        id.is_some_and(|id| self.remove(id))
    }

    fn remove(&mut self, id: PageId) -> bool {
        let mut link = &mut self.head;
        loop {
            let Some(node) = link.as_ref() else {
                return false;
            };
            if node.id == id {
                let mut removed = link.take().expect("已找到目录节点");
                *link = removed.next.take();
                self.bytes -= removed.charge;
                self.len -= 1;
                return true;
            }
            link = &mut link.as_mut().expect("目录节点存在").next;
        }
    }

    fn entries(&self) -> impl Iterator<Item = &Node<T>> {
        std::iter::successors(self.head.as_deref(), |node| node.next.as_deref())
    }
}

impl<T: HeapSize> Store<T> {
    pub(super) fn charge(value: &T) -> usize {
        size_of::<Node<T>>().saturating_add(value.heap_bytes())
    }

    pub(super) fn insert(
        &mut self,
        id: PageId,
        key: Key,
        value: T,
        pinned: bool,
    ) {
        let charge = Self::charge(&value);
        self.clock = self.clock.saturating_add(1);
        self.head = Some(Box::new(Node {
            id,
            key,
            value,
            pinned,
            charge,
            touched: self.clock,
            next: self.head.take(),
        }));
        self.len += 1;
        self.bytes += charge;
    }
}

impl<T> Drop for Store<T> {
    fn drop(&mut self) {
        while let Some(mut node) = self.head.take() {
            self.head = node.next.take();
        }
    }
}

pub(super) struct Flight {
    pub(super) id: PageId,
    pub(super) key: Key,
    pub(super) pinned: bool,
    pub(super) reserve: usize,
    pub(super) next: Option<Box<Flight>>,
}

#[derive(Default)]
pub(super) struct Flights {
    head: Option<Box<Flight>>,
    len: usize,
}

impl Flights {
    pub(super) fn len(&self) -> usize {
        self.len
    }

    pub(super) fn bytes(&self, area: Area) -> usize {
        self.entries()
            .filter(|job| job.key.area() == area)
            .map(|job| job.reserve)
            .sum()
    }

    pub(super) fn contains(&self, id: PageId) -> bool {
        self.entries().any(|job| job.id == id)
    }

    pub(super) fn find(&mut self, key: Key, visible: bool) -> Option<PageId> {
        let mut entry = self.head.as_deref_mut();
        while let Some(job) = entry {
            if job.key == key {
                job.pinned |= visible;
                return Some(job.id);
            }
            entry = job.next.as_deref_mut();
        }
        None
    }

    pub(super) fn insert(&mut self, mut job: Flight) {
        job.next = self.head.take();
        self.head = Some(Box::new(job));
        self.len += 1;
    }

    pub(super) fn take(&mut self, id: PageId) -> Option<Flight> {
        let mut link = &mut self.head;
        loop {
            if link.as_ref()?.id == id {
                let mut job = link.take()?;
                *link = job.next.take();
                self.len -= 1;
                return Some(*job);
            }
            link = &mut link.as_mut()?.next;
        }
    }

    pub(super) fn set_visible(&mut self, ids: &[PageId]) {
        let mut entry = self.head.as_deref_mut();
        while let Some(job) = entry {
            job.pinned = ids.contains(&job.id);
            entry = job.next.as_deref_mut();
        }
    }

    fn entries(&self) -> impl Iterator<Item = &Flight> {
        std::iter::successors(self.head.as_deref(), |job| job.next.as_deref())
    }
}

impl Drop for Flights {
    fn drop(&mut self) {
        while let Some(mut job) = self.head.take() {
            self.head = job.next.take();
        }
    }
}
