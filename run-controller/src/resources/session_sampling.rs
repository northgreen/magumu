//! 串行采样、出生身份复核及原子Run边界；退役等待已接受读取排空。
use super::{ledger::Ledger, process, sensor::ProcessObservation};
use composition_compat::{Error, Result};
use std::{cell::RefCell, future::Future, rc::Rc};

#[cfg(all(test, target_os = "linux"))]
#[path = "session_sampling_tests.rs"]
mod tests;

pub(super) type Roots = Vec<(String, Vec<process::ProcessRoot>, u64)>;
pub(super) type Observations = Vec<(String, u64, ProcessObservation)>;

pub(super) async fn sample(state: Rc<RefCell<Ledger>>) -> Result<()> {
    boundary(state, |_| Ok(())).await
}

pub(super) async fn boundary<T>(
    state: Rc<RefCell<Ledger>>,
    apply: impl FnOnce(&mut Ledger) -> Result<T>,
) -> Result<T> {
    boundary_with(state, read, apply).await
}

/// 注入的读取器只处理物理事实，所有提交和边界动作共用同一借用。
pub(super) async fn boundary_with<T, F, R>(
    state: Rc<RefCell<Ledger>>,
    mut read: R,
    apply: impl FnOnce(&mut Ledger) -> Result<T>,
) -> Result<T>
where
    R: FnMut(Roots) -> F,
    F: Future<Output = Result<Observations>>,
{
    let (gate, cancel) = {
        let ledger = state.borrow();
        (
            ledger.session_sampling.clone(),
            ledger.session_cancel.clone(),
        )
    };
    let _guard = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Err(Error::Closed),
        guard = gate.lock() => guard,
    };
    // 并发spawn/reap可改变出生身份；有限重采样后显式返回冲突。
    for _ in 0..8 {
        if cancel.is_cancelled() {
            return Err(Error::Closed);
        }
        let roots = snapshot(&state.borrow());
        let observations = read(roots.clone()).await?;
        if cancel.is_cancelled() {
            return Err(Error::Closed);
        }
        {
            let mut ledger = state.borrow_mut();
            if matches(&ledger, &roots) {
                for (owner, _, observation) in observations {
                    ledger.sessions.publish(&owner, observation);
                }
                return apply(&mut ledger);
            }
        }
        tokio::task::yield_now().await;
    }
    Err(Error::InvalidOperation(
        "共享进程连续变更，边界采样尚未提交".into(),
    ))
}

fn snapshot(ledger: &Ledger) -> Roots {
    ledger
        .sessions
        .0
        .iter()
        .map(|(owner, session)| {
            (owner.clone(), session.children.clone(), session.revision)
        })
        .collect()
}

fn matches(ledger: &Ledger, roots: &Roots) -> bool {
    ledger.sessions.0.len() == roots.len()
        && roots.iter().all(|(owner, roots, revision)| {
            ledger.sessions.0.get(owner).is_some_and(|session| {
                session.revision == *revision
                    && session.children.len() == roots.len()
                    && session.children.iter().zip(roots).all(|(one, two)| {
                        one.pid == two.pid && one.start == two.start
                    })
            })
        })
}

async fn read(roots: Roots) -> Result<Observations> {
    if roots.is_empty() {
        return Ok(Vec::new());
    }
    tokio::task::spawn_blocking(move || {
        roots
            .into_iter()
            .map(|(owner, roots, revision)| {
                (owner, revision, process::sample(&roots))
            })
            .collect()
    })
    .await
    .map_err(|_| Error::Closed)
}
