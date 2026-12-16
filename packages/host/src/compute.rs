//! 应用共享的有界纯计算能力；接受后由工作任务持有资源直到真实结束。
use composition_compat::{Error, Result};
use std::sync::{Arc, Mutex, OnceLock};
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore};

#[cfg(test)]
mod tests;

/// 纯计算入口的观察快照；数值只用于等待反馈与资源核对。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ComputeStatus {
    /// 已接受且尚未结束的计算数量。
    pub active: usize,
    /// 等待受理的调用数量。
    pub waiting: usize,
    /// 是否已经停止新计算准入。
    pub closed: bool,
}

#[derive(Default)]
struct Counts {
    // 按调用方申报累计已接受任务；等待许可持有量与分配器用量另行测量。
    active_payload_bytes: usize,
    peak_payload_bytes: usize,
    active: usize,
    waiting: usize,
    closed: bool,
}
struct State {
    runtime: OnceLock<tokio::runtime::Handle>,
    counts: Mutex<Counts>,
    changed: Notify,
    cpu: Arc<Semaphore>,
    slots: Arc<Semaphore>,
    bytes: Arc<Semaphore>,
    max_waiters: usize,
    max_bytes: usize,
}

/// 可跨线程共享的纯计算池，容量按应用统一配置。
///
/// 闭包只处理拥有型数据；组件副作用必须继续通过受管接口完成。
/// 丢弃等待 future 只取消尚未接受的工作，已接受的闭包继续排空。
#[derive(Clone)]
pub struct ComputePool(Arc<State>);

impl ComputePool {
    /// 创建预算并固定当前Tokio阻塞池，跨域调用复用同一个执行位置。
    /// 离线构造时延迟到首次提交绑定；所属运行时须在close完成后退出。
    pub fn new(
        concurrency: usize,
        queue_capacity: usize,
        max_waiters: usize,
        max_payload_bytes: usize,
    ) -> Result<Self> {
        if !(1..=64).contains(&concurrency)
            || !(1..=65_536).contains(&queue_capacity)
            || !(1..=65_536).contains(&max_waiters)
            || !(1..=67_108_864).contains(&max_payload_bytes)
        {
            return Err(Error::InvalidDefinition("计算池预算超出范围".into()));
        }
        let runtime = OnceLock::new();
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let _ = runtime.set(handle);
        }
        Ok(Self(Arc::new(State {
            runtime,
            counts: Mutex::new(Counts::default()),
            changed: Notify::new(),
            cpu: Arc::new(Semaphore::new(concurrency)),
            slots: Arc::new(Semaphore::new(queue_capacity)),
            bytes: Arc::new(Semaphore::new(max_payload_bytes)),
            max_waiters,
            max_bytes: max_payload_bytes,
        })))
    }

    /// 提交纯计算，bytes 为调用方持有输入的容量预算，结果由接收方负责限额。
    pub async fn run<T: Send + 'static>(
        &self,
        bytes: usize,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> Result<T> {
        if bytes > self.0.max_bytes {
            tracing::warn!(
                name: "compute_payload_rejected",
                payload_bytes = bytes,
                limit_bytes = self.0.max_bytes,
                "compute_payload_rejected",
            );
            return Err(Error::PayloadTooLarge);
        }
        let runtime = match self.0.runtime.get() {
            Some(runtime) => runtime,
            None => {
                let handle =
                    tokio::runtime::Handle::try_current().map_err(|_| {
                        Error::InvalidOperation(
                            "纯计算需要有效的Tokio运行时".into(),
                        )
                    })?;
                self.0.runtime.get_or_init(|| handle)
            }
        };
        let waiting = Waiting::enter(self.0.clone(), bytes)?;
        let slot = self
            .0
            .slots
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| Error::Closed)?;
        let byte_permit = self
            .0
            .bytes
            .clone()
            .acquire_many_owned(bytes as u32)
            .await
            .map_err(|_| Error::Closed)?;
        let cpu = self
            .0
            .cpu
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| Error::Closed)?;
        let active = waiting.accept((slot, byte_permit, cpu))?;
        let dispatch = tracing::dispatcher::get_default(Clone::clone);
        runtime
            .spawn_blocking(move || {
                tracing::dispatcher::with_default(&dispatch, || {
                    // 许可归真实任务所有，观察者取消仍可确认最终排空。
                    let _resources = active;
                    work()
                })
            })
            .await
            .map_err(|error| Error::Panicked(error.to_string()))
    }

    /// 每项计算允许申报的最大载荷字节数。
    pub fn max_payload_bytes(&self) -> usize {
        self.0.max_bytes
    }

    /// 获取当前活动和等待计数；快照本身不会提交计算。
    pub fn status(&self) -> ComputeStatus {
        let counts = self.0.counts.lock().expect("compute state");
        ComputeStatus {
            active: counts.active,
            waiting: counts.waiting,
            closed: counts.closed,
        }
    }

    /// 停止新准入并等待全部已接受闭包真实完成，可重复或并发调用。
    pub async fn close(&self) -> Result<()> {
        self.0.counts.lock().expect("compute state").closed = true;
        self.0.slots.close();
        self.0.bytes.close();
        self.0.cpu.close();
        loop {
            let changed = self.0.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            if self.0.counts.lock().expect("compute state").active == 0 {
                return Ok(());
            }
            changed.await;
        }
    }
}

struct Waiting {
    state: Option<Arc<State>>,
    started: std::time::Instant,
    payload_bytes: usize,
}
impl Waiting {
    fn enter(state: Arc<State>, payload_bytes: usize) -> Result<Self> {
        {
            let mut counts = state.counts.lock().expect("compute state");
            if counts.closed {
                return Err(Error::Closed);
            }
            if counts.waiting >= state.max_waiters {
                return Err(Error::Busy);
            }
            counts.waiting += 1;
            tracing::debug!(
                name: "compute_waiting",
                payload_bytes,
                limit_bytes = state.max_bytes,
                waiting = counts.waiting,
                active = counts.active,
                active_payload_bytes = counts.active_payload_bytes,
                peak_payload_bytes = counts.peak_payload_bytes,
                "compute_waiting",
            );
        }
        Ok(Self {
            state: Some(state),
            started: std::time::Instant::now(),
            payload_bytes,
        })
    }

    fn accept(mut self, resources: ComputePermits) -> Result<Active> {
        let state = self.state.as_ref().expect("waiting state").clone();
        let payload_bytes = self.payload_bytes;
        {
            let mut counts = state.counts.lock().expect("compute state");
            if counts.closed {
                return Err(Error::Closed);
            }
            counts.waiting -= 1;
            counts.active += 1;
            counts.active_payload_bytes += payload_bytes;
            counts.peak_payload_bytes =
                counts.peak_payload_bytes.max(counts.active_payload_bytes);
            tracing::debug!(
                name: "compute_accepted",
                payload_bytes,
                limit_bytes = state.max_bytes,
                waiting = counts.waiting,
                active = counts.active,
                active_payload_bytes = counts.active_payload_bytes,
                peak_payload_bytes = counts.peak_payload_bytes,
                wait_micros = self.started.elapsed().as_micros() as u64,
                "compute_accepted",
            );
        }
        self.state.take();
        Ok(Active {
            state,
            payload_bytes,
            resources: Some(resources),
        })
    }
}
impl Drop for Waiting {
    fn drop(&mut self) {
        if let Some(state) = self.state.take() {
            {
                let mut counts = state.counts.lock().expect("compute state");
                counts.waiting -= 1;
                tracing::debug!(
                    name: "compute_wait_cancelled",
                    payload_bytes = self.payload_bytes,
                    waiting = counts.waiting,
                    active = counts.active,
                    wait_micros = self.started.elapsed().as_micros() as u64,
                    "compute_wait_cancelled",
                );
            }
            state.changed.notify_waiters();
        }
    }
}
type ComputePermits = (
    OwnedSemaphorePermit,
    OwnedSemaphorePermit,
    OwnedSemaphorePermit,
);

struct Active {
    state: Arc<State>,
    payload_bytes: usize,
    resources: Option<ComputePermits>,
}
impl Drop for Active {
    fn drop(&mut self) {
        {
            let mut counts = self.state.counts.lock().expect("compute state");
            drop(self.resources.take());
            counts.active -= 1;
            counts.active_payload_bytes -= self.payload_bytes;
            tracing::debug!(
                name: "compute_completed",
                payload_bytes = self.payload_bytes,
                limit_bytes = self.state.max_bytes,
                waiting = counts.waiting,
                active = counts.active,
                active_payload_bytes = counts.active_payload_bytes,
                peak_payload_bytes = counts.peak_payload_bytes,
                "compute_completed",
            );
        }
        self.state.changed.notify_waiters();
    }
}
