//! 屏障控制旧样本提交和新样本冲突，边界只接受自己的成功提交。
use super::*;
use std::cell::Cell;

async fn deadline<T>(future: impl Future<Output = T>) -> T {
    tokio::time::timeout(std::time::Duration::from_secs(3), future)
        .await
        .expect("会话采样屏障超时")
}

fn ledger() -> Rc<RefCell<Ledger>> {
    let mut ledger = Ledger::new(Default::default());
    ledger.sessions.associate("server", 1);
    ledger
        .sessions
        .child("server", process::ProcessRoot { pid: 17, start: 1 });
    Rc::new(RefCell::new(ledger))
}

fn observations(roots: Roots, cpu: u64) -> Observations {
    roots
        .into_iter()
        .map(|(owner, _, revision)| {
            (
                owner,
                revision,
                ProcessObservation {
                    child_tree_cpu_ms: Some(cpu),
                    ..Default::default()
                },
            )
        })
        .collect()
}

async fn conflict_boundary(freeze: bool) {
    let state = ledger();
    let (entered, waiting) = tokio::sync::oneshot::channel();
    let (resume, resumed) = tokio::sync::oneshot::channel();
    let mut entered = Some(entered);
    let mut resumed = Some(resumed);
    let calls = Cell::new(0);
    let boundary = boundary_with(
        state.clone(),
        |roots| {
            let number = calls.get() + 1;
            calls.set(number);
            let barrier = if number == 1 {
                Some((entered.take().unwrap(), resumed.take().unwrap()))
            } else {
                None
            };
            async move {
                if let Some((entered, resumed)) = barrier {
                    entered.send(()).unwrap();
                    resumed.await.unwrap();
                }
                Ok(observations(roots, if number == 1 { 200 } else { 300 }))
            }
        },
        |ledger| {
            if freeze {
                ledger.sessions.release(1);
            } else {
                ledger.sessions.associate("server", 2);
            }
            Ok(())
        },
    );
    let old_commit = async {
        waiting.await.unwrap();
        // A提交旧100；B已捕获旧revision，新200必须触发重采样。
        state.borrow_mut().sessions.publish(
            "server",
            ProcessObservation {
                child_tree_cpu_ms: Some(100),
                ..Default::default()
            },
        );
        resume.send(()).unwrap();
    };
    let (result, ()) =
        deadline(async { tokio::join!(boundary, old_commit) }).await;
    result.unwrap();
    assert_eq!(calls.get(), 2);
    let ledger = state.borrow();
    let session = &ledger.sessions.0["server"];
    if freeze {
        assert_eq!(session.links[&1].observed, Some(300));
        assert!(session.links[&1].ended);
    } else {
        assert_eq!(session.links[&2].baseline, Some(300));
    }
}

#[tokio::test]
async fn associate_retries_conflicted_boundary_before_recording_baseline() {
    conflict_boundary(false).await;
}

#[tokio::test]
async fn release_retries_conflicted_boundary_before_freezing_observation() {
    conflict_boundary(true).await;
}

#[tokio::test]
async fn queued_boundary_reads_after_previous_sample_commits() {
    let state = ledger();
    let (entered, waiting) = tokio::sync::oneshot::channel();
    let (resume, resumed) = tokio::sync::oneshot::channel();
    let (queued, requested) = tokio::sync::oneshot::channel();
    let mut barrier = Some((entered, resumed));
    let new_read = Cell::new(false);
    let old = boundary_with(
        state.clone(),
        |roots| {
            let (entered, resumed) = barrier.take().unwrap();
            async move {
                entered.send(()).unwrap();
                resumed.await.unwrap();
                Ok(observations(roots, 100))
            }
        },
        |_| Ok(()),
    );
    let new = async {
        waiting.await.unwrap();
        queued.send(()).unwrap();
        boundary_with(
            state.clone(),
            |roots| {
                new_read.set(true);
                assert_eq!(
                    state.borrow().sessions.0["server"].total(),
                    Some(100)
                );
                std::future::ready(Ok(observations(roots, 200)))
            },
            |ledger| {
                ledger.sessions.associate("server", 2);
                Ok(())
            },
        )
        .await
    };
    let controller = async {
        requested.await.unwrap();
        assert!(!new_read.get(), "新读取须等待旧提交释放gate");
        resume.send(()).unwrap();
    };
    let (old, new, ()) =
        deadline(async { tokio::join!(old, new, controller) }).await;
    old.unwrap();
    new.unwrap();
    assert_eq!(
        state.borrow().sessions.0["server"].links[&2].baseline,
        Some(200)
    );
}

#[tokio::test]
async fn continuous_identity_changes_return_conflict_instead_of_success() {
    let state = ledger();
    let calls = Cell::new(0);
    let applied = Cell::new(false);
    let result = boundary_with(
        state.clone(),
        |roots| {
            calls.set(calls.get() + 1);
            state
                .borrow_mut()
                .sessions
                .publish("server", Default::default());
            std::future::ready(Ok(observations(roots, 200)))
        },
        |_| {
            applied.set(true);
            Ok(())
        },
    )
    .await;
    assert!(matches!(result, Err(Error::InvalidOperation(_))));
    assert_eq!(calls.get(), 8);
    assert!(!applied.get());
}

#[tokio::test]
async fn retirement_drains_accepted_read_and_rejects_boundary_commit() {
    let state = ledger();
    let (entered, waiting) = tokio::sync::oneshot::channel();
    let (resume, resumed) = tokio::sync::oneshot::channel();
    let mut barrier = Some((entered, resumed));
    let applied = Cell::new(false);
    let boundary = boundary_with(
        state.clone(),
        |roots| {
            let (entered, resumed) = barrier.take().unwrap();
            async move {
                entered.send(()).unwrap();
                resumed.await.unwrap();
                Ok(observations(roots, 200))
            }
        },
        |_| {
            applied.set(true);
            Ok(())
        },
    );
    let retire = async {
        waiting.await.unwrap();
        state.borrow().session_cancel.cancel();
        resume.send(()).unwrap();
    };
    let (result, ()) = deadline(async { tokio::join!(boundary, retire) }).await;
    assert!(matches!(result, Err(Error::Closed)));
    assert!(!applied.get());
    let read_after_retire = Cell::new(false);
    let result = boundary_with(
        state,
        |_| {
            read_after_retire.set(true);
            std::future::ready(Ok(Vec::new()))
        },
        |_| Ok(()),
    )
    .await;
    assert!(matches!(result, Err(Error::Closed)));
    assert!(!read_after_retire.get());
}
