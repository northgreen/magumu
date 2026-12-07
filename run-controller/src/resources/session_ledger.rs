//! 应用共享进程的纯内存账本；Run关联结束后仍保留出生身份与审计。
use super::{process::ProcessRoot, sensor::ProcessObservation};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub(super) struct Sessions(pub BTreeMap<String, Session>);
#[derive(Default)]
pub(super) struct Session {
    pub revision: u64,
    pub children: Vec<ProcessRoot>,
    pub completed: BTreeSet<(u32, u64)>,
    pub completed_cpu: u64,
    pub complete: bool,
    pub process: ProcessObservation,
    pub links: BTreeMap<crate::Id, Link>,
}
pub(super) struct Link {
    pub baseline: Option<u64>,
    pub observed: Option<u64>,
    pub ended: bool,
    pub complete: bool,
}
impl Sessions {
    pub fn child(&mut self, owner: &str, root: ProcessRoot) {
        let session = self.0.entry(owner.into()).or_insert_with(|| Session {
            complete: cfg!(target_os = "linux"),
            ..Default::default()
        });
        if session.completed.contains(&(root.pid, root.start)) {
            return;
        }
        if session
            .children
            .iter()
            .any(|old| old.pid == root.pid && old.start == root.start)
        {
            return;
        }
        tracing::info!(
            event = "shared_process_spawn",
            owner,
            pid = root.pid,
            birth = root.start
        );
        session.children.push(root);
        session.revision += 1;
    }
    pub fn finish(
        &mut self,
        owner: &str,
        pid: u32,
        birth: u64,
        cpu: Option<u64>,
    ) {
        let Some(session) = self.0.get_mut(owner) else {
            return;
        };
        let Some(index) = session
            .children
            .iter()
            .position(|root| root.pid == pid && root.start == birth)
        else {
            return;
        };
        let root = session.children.remove(index);
        if !session.completed.insert((root.pid, root.start)) {
            return;
        }
        session.revision += 1;
        session.process = ProcessObservation::default();
        session.complete &= cpu.is_some();
        session.completed_cpu =
            session.completed_cpu.saturating_add(cpu.unwrap_or(0));
        tracing::info!(
            event = "shared_process_reaped",
            owner,
            pid,
            birth = root.start,
            cpu_ms = cpu
        );
    }
    pub fn publish(&mut self, owner: &str, process: ProcessObservation) {
        let Some(session) = self.0.get_mut(owner) else {
            return;
        };
        session.revision += 1;
        session.process = process;
        let total = session.total();
        for link in session.links.values_mut().filter(|link| !link.ended) {
            link.complete = session.complete;
            link.observed = match (total, link.baseline) {
                (Some(total), Some(base)) => Some(total.saturating_sub(base)),
                _ => None,
            };
        }
    }
    pub fn associate(&mut self, owner: &str, run: crate::Id) {
        let session = self.0.entry(owner.into()).or_insert_with(|| Session {
            complete: cfg!(target_os = "linux"),
            ..Default::default()
        });
        if session.links.contains_key(&run) {
            return;
        }
        let baseline = session.total();
        tracing::info!(
            event = "shared_process_associate",
            owner,
            run,
            baseline_cpu_ms = baseline
        );
        session.links.insert(
            run,
            Link {
                baseline,
                observed: baseline.map(|_| 0),
                ended: false,
                complete: session.complete,
            },
        );
    }
    pub fn release(&mut self, run: crate::Id) {
        for (owner, session) in &mut self.0 {
            if let Some(link) = session.links.get_mut(&run)
                && !link.ended
            {
                link.ended = true;
                tracing::info!(
                    event = "shared_process_disassociate",
                    owner,
                    run,
                    observed_cpu_ms = link.observed
                );
            }
        }
    }
    /// 共享RSS仅在活动关联显示；CPU为该Run关联后的增量。
    pub fn project(&self, run: crate::Id, output: &mut ProcessObservation) {
        for session in self.0.values() {
            let Some(link) = session.links.get(&run) else {
                continue;
            };
            output.child_tree_cpu_ms =
                add(output.child_tree_cpu_ms, link.observed);
            if !link.ended {
                output.child_tree_rss_bytes = add(
                    output.child_tree_rss_bytes,
                    session.process.child_tree_rss_bytes,
                );
            }
            output.child_cpu_complete &= link.complete;
        }
    }
}
impl Session {
    pub fn total(&self) -> Option<u64> {
        if !self.complete {
            return None;
        }
        if self.children.is_empty() {
            return Some(self.completed_cpu);
        }
        self.process
            .child_tree_cpu_ms
            .map(|live| live.saturating_add(self.completed_cpu))
    }
}
fn add(one: Option<u64>, two: Option<u64>) -> Option<u64> {
    match (one, two) {
        (Some(one), Some(two)) => Some(one.saturating_add(two)),
        (one, two) => one.or(two),
    }
}
