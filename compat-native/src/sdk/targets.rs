//! SDK 本地租约、传输批次与宿主导出引用的安全点回收
use super::{Handler, Host};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Weak, mpsc},
};

/// 编码期间持有本批本地租约；只有完整响应编码成功才提交导出
#[derive(Default)]
pub(crate) struct Exports(Vec<Arc<LocalTarget>>);
impl Exports {
    pub(crate) fn retain(&mut self, lease: Arc<LocalTarget>) {
        self.0.push(lease);
    }
    pub(crate) fn append(&mut self, other: &mut Self) {
        self.0.append(&mut other.0);
    }
    pub(crate) fn commit(self) {
        for lease in &self.0 {
            let _ = lease.sender.send(TargetEvent::Export(lease.target));
        }
    }
}

#[derive(Default)]
pub(super) struct Targets {
    pub(super) local: BTreeMap<u64, Weak<LocalTarget>>,
    pub(super) exported: BTreeSet<u64>,
    events: Events,
}
struct Events {
    sender: mpsc::Sender<TargetEvent>,
    receiver: mpsc::Receiver<TargetEvent>,
}
enum TargetEvent {
    Export(u64),
    Collect(u64),
}
impl Default for Events {
    fn default() -> Self {
        let (sender, receiver) = mpsc::channel();
        Self { sender, receiver }
    }
}
/// 本地引用与导出引用独立；取消尚未交付的批次只释放本地引用
pub(crate) struct LocalTarget {
    target: u64,
    sender: mpsc::Sender<TargetEvent>,
}
impl Drop for LocalTarget {
    fn drop(&mut self) {
        let _ = self.sender.send(TargetEvent::Collect(self.target));
    }
}
impl Host {
    pub(crate) fn local_target(&self, target: u64) -> Arc<LocalTarget> {
        let mut targets = self.3.borrow_mut();
        if let Some(lease) = targets.local.get(&target).and_then(Weak::upgrade)
        {
            return lease;
        }
        let lease = Arc::new(LocalTarget {
            target,
            sender: targets.events.sender.clone(),
        });
        targets.local.insert(target, Arc::downgrade(&lease));
        lease
    }
    pub(crate) fn claim_local(&self, wire: &crate::Wire) {
        if let crate::Wire::Guest(cap) = wire {
            self.3.borrow_mut().exported.remove(&cap.id);
        }
    }
    pub(crate) fn stage_exports(&self, mut exports: Exports) {
        self.0.borrow_mut().exports.append(&mut exports);
    }
}
impl super::Module {
    pub(super) fn collect_targets(&mut self) {
        loop {
            let event = self.targets.borrow_mut().events.receiver.try_recv();
            let Ok(event) = event else { break };
            match event {
                TargetEvent::Export(target) => {
                    self.targets.borrow_mut().exported.insert(target);
                }
                TargetEvent::Collect(target) => self.release_target(target),
            }
        }
    }
    pub(super) fn release_target(&self, target: u64) {
        if target == 0 {
            return;
        }
        let mut targets = self.targets.borrow_mut();
        let local = targets
            .local
            .get(&target)
            .is_some_and(|lease| lease.strong_count() != 0);
        if local || targets.exported.contains(&target) {
            return;
        }
        targets.local.remove(&target);
        drop(targets);
        // handler 析构可能产生新的 Collect；始终在结束表借用后析构
        let removed: Option<Handler> =
            self.objects.borrow_mut().remove(&target);
        drop(removed);
    }
}
