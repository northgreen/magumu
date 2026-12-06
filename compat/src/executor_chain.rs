//! 私有延续证明；公开上下文投影无法生成，跨core只显式搬运已有令牌。
use std::{
    future::Future,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

/// 同一次已接受执行的共享活性租约；令牌克隆延长该次执行而非新增计数。
pub(crate) struct Activity(Arc<AtomicUsize>);
impl Activity {
    pub(crate) fn start(counter: Arc<AtomicUsize>) -> Arc<Self> {
        counter.fetch_add(1, Ordering::AcqRel);
        Arc::new(Self(counter))
    }
}
impl Drop for Activity {
    fn drop(&mut self) {
        let previous = self.0.fetch_sub(1, Ordering::AcqRel);
        assert!(previous != 0, "executor activity count underflow");
    }
}
#[derive(Clone)]
pub(crate) struct CallChain(Arc<Link>);
struct Link {
    _activity: Arc<Activity>,
    _parent: Option<CallChain>,
    budget: Arc<AtomicUsize>,
}
tokio::task_local! { static CHAIN: CallChain; }
impl CallChain {
    /// 只供真实分派器进入已接受处理器时建立；外部没有构造/注入入口。
    pub(crate) async fn scope<F: Future>(
        parent: Option<Self>,
        activity: Arc<Activity>,
        future: F,
    ) -> F::Output {
        let budget = parent
            .as_ref()
            .map(|chain| chain.0.budget.clone())
            .unwrap_or_else(|| Arc::new(AtomicUsize::new(0)));
        let chain = Self(Arc::new(Link {
            _activity: activity,
            _parent: parent,
            budget,
        }));
        CHAIN.scope(chain, future).await
    }
    /// 嵌套分派共享操作额度，spawn及等待均不刷新额度。
    pub(crate) async fn checkpoint() {
        const CHECKPOINTS_PER_YIELD: usize = 64;
        let exhausted = CHAIN
            .try_with(|chain| {
                chain
                    .0
                    .budget
                    .fetch_update(
                        Ordering::Relaxed,
                        Ordering::Relaxed,
                        |used| Some((used + 1) % CHECKPOINTS_PER_YIELD),
                    )
                    .expect("cooperative counter update")
                    == CHECKPOINTS_PER_YIELD - 1
            })
            .expect("object dispatch requires managed call chain");
        if exhausted {
            tokio::task::yield_now().await;
        }
    }
    fn capture() -> Option<Self> {
        CHAIN.try_with(|chain| Self(chain.0.clone())).ok()
    }
}
/// 根、真实已接受调用的延续及core清理三种入口，保持显式来源。
#[derive(Clone)]
pub(crate) enum Source {
    Root,
    Continuation(CallChain),
    Cleanup,
}
impl Source {
    pub(crate) fn capture(cleanup: bool) -> Self {
        if cleanup {
            return Self::Cleanup;
        }
        CallChain::capture()
            .map(Self::Continuation)
            .unwrap_or(Self::Root)
    }
    pub(crate) fn is_root(&self) -> bool {
        matches!(self, Self::Root)
    }
    pub(crate) fn lineage(&self) -> Option<CallChain> {
        match self {
            Self::Continuation(chain) => Some(chain.clone()),
            _ => None,
        }
    }
}
#[cfg(test)]
#[path = "executor_chain_tests.rs"]
mod tests;
