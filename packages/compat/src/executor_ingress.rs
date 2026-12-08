//! 入口票据覆盖reserve到分派的间隙；关闭与受理共享同步线性点。
use crate::{
    Error, Result,
    admission::{Admission, QueuePermit},
    executor_chain::{CallChain, Source},
};
use std::sync::{Arc, Mutex};
use tokio::sync::Notify;

#[derive(Default)]
struct Phase {
    stopping: bool,
    terminated: bool,
    pending: usize,
}
#[derive(Clone, Default)]
pub(crate) struct Ingress(Arc<Shared>);
#[derive(Default)]
struct Shared {
    phase: Mutex<Phase>,
    stopped: Notify,
}
/// 预算归还与受理票据一起在取出命令时释放；取消未发送future也会归还。
pub(crate) struct Reservation {
    _budget: QueuePermit,
    _accepted: Accepted,
    source: Source,
}
impl Reservation {
    pub(crate) fn lineage(&self) -> Option<CallChain> {
        self.source.lineage()
    }
}
struct Accepted(Ingress);
impl Drop for Accepted {
    fn drop(&mut self) {
        let mut phase = self.0.0.phase.lock().expect("executor ingress lock");
        phase.pending =
            phase.pending.checked_sub(1).expect("accepted entry count");
    }
}
impl Ingress {
    /// 来源在调用者边缘捕获；延续令牌随票据跨core搬运并保留原执行租约。
    pub(crate) async fn reserve(
        &self,
        admission: Option<&Admission>,
        bytes: usize,
        source: Source,
    ) -> Result<Reservation> {
        let stopped = self.0.stopped.notified();
        tokio::pin!(stopped);
        stopped.as_mut().enable();
        self.check_open(&source)?;
        let budget = match admission {
            None => None,
            Some(admission) if !source.is_root() => {
                Some(admission.enter(bytes).await?)
            }
            Some(admission) => Some(tokio::select! {
                result = admission.enter(bytes) => result?,
                _ = &mut stopped => return Err(Error::Closed),
            }),
        };
        let mut phase = self.0.phase.lock().expect("executor ingress lock");
        if phase.terminated || (phase.stopping && source.is_root()) {
            return Err(Error::Closed);
        }
        phase.pending = phase
            .pending
            .checked_add(1)
            .expect("accepted entry count exhausted");
        Ok(Reservation {
            _budget: budget,
            _accepted: Accepted(self.clone()),
            source,
        })
    }
    fn check_open(&self, source: &Source) -> Result<()> {
        let phase = self.0.phase.lock().expect("executor ingress lock");
        if phase.terminated || (phase.stopping && source.is_root()) {
            return Err(Error::Closed);
        }
        Ok(())
    }
    pub(crate) fn pending(&self) -> usize {
        self.0.phase.lock().expect("executor ingress lock").pending
    }
    /// 新根请求在此停止；已有票据、回调和清理仍可继续发送。
    pub(crate) fn stop_roots(&self) {
        self.0.phase.lock().expect("executor ingress lock").stopping = true;
        self.0.stopped.notify_waiters();
    }
    /// 调用方在本地域同步计算active/undo/fault；最终判断与票据受理同锁。
    pub(crate) fn finish(&self, local_remaining: usize) -> Result<()> {
        let mut phase = self.0.phase.lock().expect("executor ingress lock");
        let remaining = phase.pending.saturating_add(local_remaining);
        if remaining != 0 {
            return Err(Error::ResidualEffects(remaining));
        }
        phase.terminated = true;
        Ok(())
    }
}
#[cfg(test)]
#[path = "executor_ingress_tests.rs"]
mod tests;
