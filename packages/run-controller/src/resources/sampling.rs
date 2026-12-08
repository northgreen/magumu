//! 阻塞采样与共享缓存发布；RefCell借用均在await之前结束。
use super::{
    ledger::{Ledger, RootSample},
    process, scan, sensor,
};
use std::{cell::RefCell, rc::Rc, sync::Arc};
use tokio::sync::Mutex;

pub(super) async fn sample(
    state: Rc<RefCell<Ledger>>,
    gate: Arc<Mutex<()>>,
) -> composition_compat::Result<()> {
    let _guard = gate.lock().await;
    let (roots, global, children, config) = {
        let mut ledger = state.borrow_mut();
        let interval = ledger.config.scan_interval_ms.get();
        let roots = ledger
            .samples
            .iter_mut()
            .filter(|(_, sample)| due(sample, interval))
            .map(|(root, sample)| {
                (
                    root.clone(),
                    sample
                        .cursor
                        .take()
                        .unwrap_or_else(|| scan::Cursor::new(root.clone())),
                )
            })
            .collect::<Vec<_>>();
        let global = if due(&ledger.global, interval) {
            let roots = ledger.roots.clone();
            Some(
                ledger
                    .global
                    .cursor
                    .take()
                    .unwrap_or_else(|| scan::Cursor::many(roots)),
            )
        } else {
            None
        };
        let children = ledger
            .claims
            .iter()
            .filter(|(_, claim)| !claim.released)
            .map(|(run, claim)| (*run, claim.children.clone()))
            .collect::<Vec<_>>();
        (roots, global, children, ledger.config.clone())
    };
    if roots.is_empty() && global.is_none() {
        return Ok(());
    }
    let (samples, global, processes) = tokio::task::spawn_blocking(move || {
        let samples = roots
            .into_iter()
            .map(|(root, cursor)| {
                let (cursor, disk) = cursor.step(&config);
                (root, cursor, disk)
            })
            .collect::<Vec<_>>();
        let global = global.map(|cursor| cursor.step(&config));
        let processes = children
            .into_iter()
            .map(|(run, roots)| (run, process::sample(&roots)))
            .collect::<Vec<_>>();
        (samples, global, processes)
    })
    .await
    .map_err(|_| {
        composition_compat::Error::InvalidOperation("资源采样任务失败".into())
    })?;
    let mut ledger = state.borrow_mut();
    for (root, cursor, disk) in samples {
        publish(ledger.samples.entry(root).or_default(), cursor, disk);
    }
    if let Some((cursor, disk)) = global {
        publish(&mut ledger.global, cursor, disk);
    }
    for (run, process) in processes {
        if let Some(claim) = ledger.claims.get_mut(&run) {
            let mut process = process;
            process.completed_child_cpu_ms = claim.completed_cpu_ms;
            process.child_cpu_complete = claim.cpu_complete;
            process.child_tree_cpu_ms =
                match (process.child_tree_cpu_ms, claim.completed_cpu_ms) {
                    (Some(live), Some(done)) => Some(live.saturating_add(done)),
                    (live, done) => live.or(done),
                };
            claim.process = process;
        }
    }
    Ok(())
}
fn due(sample: &RootSample, interval: u64) -> bool {
    sample.updated_at_ms == 0
        || super::now_ms().saturating_sub(sample.updated_at_ms) >= interval
}
fn publish(
    sample: &mut RootSample,
    cursor: Option<scan::Cursor>,
    disk: sensor::DiskObservation,
) {
    sample.updated_at_ms = disk.sampled_at_ms;
    sample.cursor = cursor;
    // 完整结果仍是总量权威，分批刷新期间只更新容量事实及不完整标志。
    if disk.partial && sample.baseline.is_some() {
        sample.disk.partial = true;
        sample.disk.filesystem_available_bytes =
            disk.filesystem_available_bytes;
        return;
    }
    if sample.baseline.is_none() && !disk.partial {
        sample.baseline = disk.allocated_bytes;
    }
    sample.disk = disk;
}
