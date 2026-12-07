//! 生命周期故障注入仅位于私有测试边界。
use super::*;
use std::{
    cell::RefCell,
    sync::{Arc, atomic::AtomicUsize},
    time::Duration,
};

struct TlsExit {
    finished: Arc<AtomicUsize>,
    entered: Option<oneshot::Sender<()>>,
    release: Option<std::sync::mpsc::Receiver<()>>,
}
impl Drop for TlsExit {
    fn drop(&mut self) {
        if let Some(entered) = self.entered.take() {
            let _ = entered.send(());
        }
        if let Some(release) = self.release.take() {
            let _ = release.recv_timeout(Duration::from_secs(5));
        }
        self.finished.fetch_add(1, Ordering::SeqCst);
    }
}
thread_local! { static EXIT: RefCell<Option<TlsExit>> = const { RefCell::new(None) }; }
struct CodeGuard {
    finished: Arc<AtomicUsize>,
    dropped: Arc<AtomicUsize>,
    premature: Arc<AtomicUsize>,
}
impl Drop for CodeGuard {
    fn drop(&mut self) {
        if self.finished.load(Ordering::SeqCst) == 0 {
            self.premature.fetch_add(1, Ordering::SeqCst);
        }
        self.dropped.fetch_add(1, Ordering::SeqCst);
    }
}
#[tokio::test]
async fn close_cancelled_during_tls_join_resumes_and_releases_guard_last() {
    let finished = Arc::new(AtomicUsize::new(0));
    let dropped = Arc::new(AtomicUsize::new(0));
    let premature = Arc::new(AtomicUsize::new(0));
    let (entered, waiting) = oneshot::channel();
    let (release, blocked) = std::sync::mpsc::channel();
    let tls = finished.clone();
    let worker = start_worker_with(
        WorkerSettings::default(),
        move || {
            EXIT.with(|slot| {
                *slot.borrow_mut() = Some(TlsExit {
                    finished: tls,
                    entered: Some(entered),
                    release: Some(blocked),
                })
            });
        },
        || {},
    )
    .await
    .unwrap();
    let mut pool = WorkerPool {
        workers: vec![worker],
        guards: vec![],
    };
    pool.keep_alive(CodeGuard {
        finished: finished.clone(),
        dropped: dropped.clone(),
        premature: premature.clone(),
    });
    {
        let mut closing = Box::pin(pool.close());
        tokio::select! {
            result = &mut closing => panic!("close completed before TLS release: {result:?}"),
            result = waiting => result.unwrap(),
        }
        drop(closing);
    }
    assert_eq!(finished.load(Ordering::SeqCst), 0);
    assert_eq!(dropped.load(Ordering::SeqCst), 0);
    assert_eq!(pool.domains().len(), 1);
    release.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(3), pool.close())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(finished.load(Ordering::SeqCst), 1);
    assert_eq!(dropped.load(Ordering::SeqCst), 1);
    assert_eq!(premature.load(Ordering::SeqCst), 0);
}
#[tokio::test]
async fn real_thread_panic_is_joined_and_fault_retains_code_guard() {
    let finished = Arc::new(AtomicUsize::new(0));
    let tls = finished.clone();
    let dropped = Arc::new(AtomicUsize::new(0));
    let premature = Arc::new(AtomicUsize::new(0));
    let worker = start_worker_with(
        WorkerSettings::default(),
        move || {
            EXIT.with(|slot| {
                *slot.borrow_mut() = Some(TlsExit {
                    finished: tls,
                    entered: None,
                    release: None,
                })
            });
        },
        || panic!("injected real thread exit"),
    )
    .await
    .unwrap();
    let mut pool = WorkerPool {
        workers: vec![worker],
        guards: vec![],
    };
    pool.keep_alive(CodeGuard {
        finished: finished.clone(),
        dropped: dropped.clone(),
        premature: premature.clone(),
    });
    // 在池发起预检前，线程已异常退出；Closed通道仍须走真实join。
    let (reply, stopped) = oneshot::channel();
    assert!(pool.workers[0].stop.send(reply).is_ok());
    stopped.await.unwrap().unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        while !pool.workers[0].thread.as_ref().unwrap().is_finished() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(matches!(
        pool.workers[0].domain.dispatcher.check_idle().await,
        Err(Error::Closed)
    ));
    for _ in 0..2 {
        assert!(matches!(pool.close().await,
            Err(Error::Panicked(message)) if message == "injected real thread exit"));
        assert_eq!(finished.load(Ordering::SeqCst), 1);
        assert_eq!(dropped.load(Ordering::SeqCst), 0);
        assert_eq!(pool.domains().len(), 1);
        assert!(pool.workers[0].thread.is_none());
        assert!(pool.workers[0].joining.is_none());
    }
    // 测试已观察真实join；仅在测试私有域回收已结束线程的故障记录。
    pool.workers.clear();
    drop(pool);
    assert_eq!(dropped.load(Ordering::SeqCst), 1);
    assert_eq!(premature.load(Ordering::SeqCst), 0);
}
#[tokio::test]
async fn partial_start_failure_joins_every_started_domain_and_tls() {
    let exited = Arc::new(AtomicUsize::new(0));
    let finished = Arc::new(AtomicUsize::new(0));
    let mut index = 0;
    let settings = WorkerSettings {
        workers: 3,
        ..WorkerSettings::default()
    };
    let result = WorkerPool::start_with(settings, |_| {
        let (exited, finished) = (exited.clone(), finished.clone());
        index += 1;
        let fail = index == 3;
        async move {
            if fail {
                return Err(Error::InvalidOperation(
                    "injected spawn failure".into(),
                ));
            }
            start_worker_with(
                settings,
                move || {
                    EXIT.with(|slot| {
                        *slot.borrow_mut() = Some(TlsExit {
                            finished,
                            entered: None,
                            release: None,
                        })
                    });
                },
                move || {
                    exited.fetch_add(1, Ordering::SeqCst);
                },
            )
            .await
        }
    })
    .await;
    assert!(matches!(result, Err(Error::InvalidOperation(message))
        if message == "injected spawn failure"));
    assert_eq!(exited.load(Ordering::SeqCst), 2);
    assert_eq!(finished.load(Ordering::SeqCst), 2);
}
#[tokio::test]
async fn startup_thread_panic_reports_joined_panic_after_tls() {
    let finished = Arc::new(AtomicUsize::new(0));
    let tls = finished.clone();
    let result = start_worker_with(
        WorkerSettings::default(),
        move || {
            EXIT.with(|slot| {
                *slot.borrow_mut() = Some(TlsExit {
                    finished: tls,
                    entered: None,
                    release: None,
                })
            });
            panic!("injected startup panic");
        },
        || {},
    )
    .await;
    assert!(
        matches!(result, Err(Error::Panicked(message)) if message == "injected startup panic")
    );
    assert_eq!(finished.load(Ordering::SeqCst), 1);
}
