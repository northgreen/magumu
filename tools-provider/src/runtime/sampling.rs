//! Linux真实进程树采样，以出生时间防止PID复用；终态采样先于reap。
use crate::resources::ProcessObservation;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};

/// 受管采样实例，外围记账服务在真实spawn和reap边缘调用。
#[derive(Default)]
pub struct ProcessSampler {
    roots: RefCell<BTreeMap<u32, ProcessRoot>>,
}
#[composition_compat::component_interface(
    namespace = "tools",
    name = "process_sampler",
    version = 1,
    portable
)]
impl ProcessSampler {
    /// PID来自真实进程创建回执，绑定权限由宿主持有。
    pub fn child(&self, pid: u32) -> composition_compat::Result<()> {
        if let Some(root) = root(pid) {
            self.roots.borrow_mut().insert(pid, root);
        }
        Ok(())
    }
    /// 原Child已reap，移除本实例的归属根。
    pub fn finish(&self, pid: u32) -> composition_compat::Result<()> {
        self.roots.borrow_mut().remove(&pid);
        Ok(())
    }
    /// 返回有界实时观测，平台能力缺失保留None。
    pub fn observe(&self) -> composition_compat::Result<ProcessObservation> {
        let roots: Vec<_> = self.roots.borrow().values().cloned().collect();
        Ok(sample(&roots))
    }
}

/// 真实spawn后取得的根身份。
#[derive(Clone, Debug)]
struct ProcessRoot {
    pub pid: u32,
    pub start: u64,
}
#[derive(Clone, Debug)]
struct Fact {
    parent: u32,
    start: u64,
    rss: u64,
    cpu: u64,
    own_cpu: u64,
}
fn root(pid: u32) -> Option<ProcessRoot> {
    fact(pid).map(|fact| ProcessRoot {
        pid,
        start: fact.start,
    })
}
fn sample(roots: &[ProcessRoot]) -> ProcessObservation {
    let mut observation = ProcessObservation::default();
    if let Some(host) = fact(std::process::id()) {
        observation.host_rss_bytes = Some(host.rss);
        observation.host_cpu_ms = Some(host.own_cpu);
    }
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
        own_cpu: value(11)?
            .checked_add(value(12)?)?
            .checked_mul(1000)?
            .checked_div(ticks)?,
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
#[cfg(target_os = "linux")]
pub(super) async fn terminal_cpu(pid: u32) -> Option<u64> {
    loop {
        match exited(pid) {
            Ok(true) => return fact(pid).map(|fact| fact.cpu),
            Ok(false) => {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            Err(_) => return None,
        }
    }
}
#[cfg(target_os = "linux")]
fn exited(pid: u32) -> std::io::Result<bool> {
    let mut info = std::mem::MaybeUninit::<nix::libc::siginfo_t>::zeroed();
    // WNOWAIT保留原Child回收权；info指向有效可写siginfo存储。
    let result = unsafe {
        nix::libc::waitid(
            nix::libc::P_PID,
            pid,
            info.as_mut_ptr(),
            nix::libc::WEXITED | nix::libc::WNOWAIT | nix::libc::WNOHANG,
        )
    };
    if result != 0 {
        return Err(std::io::Error::last_os_error());
    }
    // waitid成功初始化info，零PID表示当前尚无已退出子进程。
    Ok(unsafe { info.assume_init().si_pid() } != 0)
}
#[cfg(not(target_os = "linux"))]
pub(super) async fn terminal_cpu(_: u32) -> Option<u64> {
    None
}
