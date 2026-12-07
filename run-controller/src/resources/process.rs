//! Linux工具进程树采样；归属起点由真实spawn回执登记，禁止模型自报PID。
use super::sensor::ProcessObservation;
use std::collections::{BTreeMap, BTreeSet};

/// 内核进程出生身份，防止PID复用串到后来的无关进程。
#[derive(Clone, Debug)]
pub(super) struct ProcessRoot {
    pub pid: u32,
    pub start: u64,
}
#[derive(Clone, Debug)]
struct Fact {
    parent: u32,
    start: u64,
    rss: u64,
    cpu: u64,
}
/// 登记当前真实进程的出生时间；平台缺少能力时保持空登记。
pub(super) fn root(pid: u32) -> Option<ProcessRoot> {
    fact(pid).map(|fact| ProcessRoot {
        pid,
        start: fact.start,
    })
}
/// 调用方已经用WNOWAIT确认退出，读取后由原Child负责reap。
#[cfg(target_os = "linux")]
pub(super) fn terminal_cpu(pid: u32) -> Option<u64> {
    fact(pid).map(|fact| fact.cpu)
}
/// 单批有界读取proc；实际值属于子树，宿主总量仍独立保留。
pub(super) fn sample(roots: &[ProcessRoot]) -> ProcessObservation {
    let mut observation = super::sensor::process();
    if roots.is_empty() {
        return observation;
    }
    let Some(facts) = facts() else {
        return observation;
    };
    let mut owned: BTreeSet<u32> = roots
        .iter()
        .filter_map(|root| {
            facts
                .get(&root.pid)
                .filter(|fact| fact.start == root.start)
                .map(|_| root.pid)
        })
        .collect();
    // 深度有限，迭代发现后代；存在竞争时报告当前采样，原子快照只来自完整扫描。
    for _ in 0..64 {
        let children: Vec<_> = facts
            .iter()
            .filter(|(pid, fact)| {
                !owned.contains(pid) && owned.contains(&fact.parent)
            })
            .map(|(pid, _)| *pid)
            .collect();
        if children.is_empty() {
            break;
        }
        owned.extend(children);
    }
    if owned.is_empty() {
        return observation;
    }
    observation.child_tree_rss_bytes = Some(
        owned
            .iter()
            .filter_map(|pid| facts.get(pid))
            .fold(0_u64, |total, fact| total.saturating_add(fact.rss)),
    );
    observation.child_tree_cpu_ms = Some(
        owned
            .iter()
            .filter_map(|pid| facts.get(pid))
            .fold(0_u64, |total, fact| total.saturating_add(fact.cpu)),
    );
    observation
}
#[cfg(target_os = "linux")]
fn facts() -> Option<BTreeMap<u32, Fact>> {
    let entries = std::fs::read_dir("/proc").ok()?;
    let mut facts = BTreeMap::new();
    for (index, entry) in entries.enumerate() {
        if index >= 8192 {
            return None;
        }
        let pid = entry.ok()?.file_name().to_str()?.parse::<u32>();
        if let Ok(pid) = pid
            && let Some(fact) = fact(pid)
        {
            facts.insert(pid, fact);
        }
    }
    Some(facts)
}
#[cfg(not(target_os = "linux"))]
fn facts() -> Option<BTreeMap<u32, Fact>> {
    None
}
#[cfg(target_os = "linux")]
fn fact(pid: u32) -> Option<Fact> {
    use nix::unistd::{SysconfVar, sysconf};
    let input = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let (_, fields) = input.rsplit_once(')')?;
    let values: Vec<_> = fields.split_whitespace().collect();
    let value = |index: usize| values.get(index)?.parse::<u64>().ok();
    let ticks = u64::try_from(sysconf(SysconfVar::CLK_TCK).ok()??).ok()?;
    let page = u64::try_from(sysconf(SysconfVar::PAGE_SIZE).ok()??).ok()?;
    Some(Fact {
        parent: u32::try_from(value(1)?).ok()?,
        start: value(19)?,
        rss: value(21)?.checked_mul(page)?,
        cpu: value(11)?
            .checked_add(value(12)?)?
            .checked_add(value(13)?)?
            .checked_add(value(14)?)?
            .checked_mul(1000)?
            .checked_div(ticks)?,
    })
}
#[cfg(not(target_os = "linux"))]
fn fact(_: u32) -> Option<Fact> {
    None
}
