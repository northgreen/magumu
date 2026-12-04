//! 真实计算线程、受理后取消与有界等待的资源回收验收。
use composition_compat::Error;
use composition_host::compute::ComputePool;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Barrier};
use std::task::Poll;

struct FinalCodeGuard(ComputePool);
impl Drop for FinalCodeGuard {
    fn drop(&mut self) {
        assert!(self.0.status().closed);
        assert_eq!(self.0.status().active, 0);
    }
}

#[test]
fn separate_local_runtimes_share_one_designated_compute_executor() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(1)
        .thread_keep_alive(std::time::Duration::from_secs(60))
        .build()
        .unwrap();
    runtime.block_on(async {
        let pool = ComputePool::new(1, 2, 2, 32).unwrap();
        let mut identities = std::collections::HashSet::new();
        for _ in 0..3 {
            let compute = pool.clone();
            let (reply, response) = tokio::sync::oneshot::channel();
            let worker = std::thread::spawn(move || {
                let local = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap();
                let thread = local
                    .block_on(compute.run(0, || std::thread::current().id()))
                    .unwrap();
                reply.send(thread).unwrap();
            });
            identities.insert(response.await.unwrap());
            worker.join().unwrap();
        }
        assert_eq!(
            identities.len(),
            1,
            "不同工作域必须复用应用指定的计算执行器"
        );
        pool.close().await.unwrap();
    });
}

#[tokio::test]
async fn panicked_pure_work_releases_budget_and_reports_typed_error() {
    let pool = ComputePool::new(1, 1, 1, 16).unwrap();
    let result = pool.run(8, || panic!("计算故障注入")).await;
    assert!(matches!(result, Err(Error::Panicked(_))));
    assert_eq!(pool.status().active, 0);
    assert_eq!(pool.run(8, || 7).await.unwrap(), 7);
    pool.close().await.unwrap();
}

#[tokio::test]
async fn continuous_cpu_work_keeps_scope_control_and_shutdown_progress() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = composition_host::Application::new();
            app.start().await.unwrap();
            app.configure_execution(composition_host::ExecutionSettings {
                workers: 1,
                cpu_concurrency: 1,
                ..Default::default()
            })
            .await
            .unwrap();
            let pool = app.compute();
            app.retain_execution_code(FinalCodeGuard(pool.clone()))
                .await
                .unwrap();
            let stop = Arc::new(AtomicBool::new(false));
            let iterations = Arc::new(AtomicU64::new(0));
            let stopped = stop.clone();
            let count = iterations.clone();
            let compute = pool.clone();
            let (started, observed) = tokio::sync::oneshot::channel();
            let job = tokio::spawn(async move {
                compute
                    .run(0, move || {
                        count.fetch_add(1, Ordering::AcqRel);
                        started.send(()).unwrap();
                        while !stopped.load(Ordering::Acquire) {
                            let value = count.fetch_add(1, Ordering::AcqRel);
                            std::hint::black_box(
                                value.wrapping_mul(6364136223846793005),
                            );
                        }
                    })
                    .await
            });
            observed.await.unwrap();
            let scope =
                app.scope("cpu.control.progress", vec![]).await.unwrap();
            assert!(app.status().await.unwrap().get(scope.id()).is_some());
            scope.close().await.unwrap();
            assert_eq!(pool.status().active, 1);
            assert!(iterations.load(Ordering::Acquire) > 0);
            let mut shutdown = Box::pin(app.shutdown());
            std::future::poll_fn(|cx| {
                assert!(shutdown.as_mut().poll(cx).is_pending());
                Poll::Ready(())
            })
            .await;
            stop.store(true, Ordering::Release);
            job.await.unwrap().unwrap();
            shutdown.await.unwrap();
            assert_eq!(pool.status().active, 0);
        })
        .await;
}

#[tokio::test]
async fn accepted_computation_survives_observer_drop_and_close_waits() {
    let pool = ComputePool::new(1, 1, 1, 64).unwrap();
    let release = Arc::new(Barrier::new(2));
    let gate = release.clone();
    let (started, observed) = tokio::sync::oneshot::channel();
    let submitted = pool.clone();
    let observer = tokio::spawn(async move {
        submitted
            .run(16, move || {
                started.send(std::thread::current().id()).unwrap();
                gate.wait();
            })
            .await
    });
    let thread = observed.await.unwrap();
    assert_ne!(thread, std::thread::current().id());
    observer.abort();
    let _ = observer.await;
    assert_eq!(pool.status().active, 1);

    let mut close = Box::pin(pool.close());
    std::future::poll_fn(|cx| {
        assert!(close.as_mut().poll(cx).is_pending());
        Poll::Ready(())
    })
    .await;
    release.wait();
    close.await.unwrap();
    assert_eq!(pool.status().active, 0);
    assert!(matches!(pool.run(1, || ()).await, Err(Error::Closed)));
}

#[tokio::test]
async fn two_jobs_execute_on_distinct_threads_with_shared_budget() {
    let pool = ComputePool::new(2, 2, 2, 64).unwrap();
    let barrier = Arc::new(Barrier::new(2));
    let mut work = Vec::new();
    for _ in 0..2 {
        let pool = pool.clone();
        let barrier = barrier.clone();
        work.push(tokio::spawn(async move {
            pool.run(16, move || {
                barrier.wait();
                std::thread::current().id()
            })
            .await
            .unwrap()
        }));
    }
    let first = work.remove(0).await.unwrap();
    let second = work.remove(0).await.unwrap();
    assert_ne!(first, second);
    pool.close().await.unwrap();
    assert_eq!(pool.status().active, 0);
}

#[tokio::test]
async fn waiting_is_bounded_cancellable_and_payload_checked() {
    let pool = ComputePool::new(1, 1, 1, 32).unwrap();
    assert!(matches!(
        pool.run(33, || ()).await,
        Err(Error::PayloadTooLarge)
    ));
    let release = Arc::new(Barrier::new(2));
    let gate = release.clone();
    let submitted = pool.clone();
    let (started, observed) = tokio::sync::oneshot::channel();
    let active = tokio::spawn(async move {
        submitted
            .run(32, move || {
                started.send(()).unwrap();
                gate.wait();
            })
            .await
    });
    observed.await.unwrap();
    let mut waiting = Box::pin(pool.run(1, || ()));
    std::future::poll_fn(|cx| {
        assert!(waiting.as_mut().poll(cx).is_pending());
        Poll::Ready(())
    })
    .await;
    assert_eq!(pool.status().waiting, 1);
    assert!(matches!(pool.run(1, || ()).await, Err(Error::Busy)));
    drop(waiting);
    assert_eq!(pool.status().waiting, 0);
    release.wait();
    active.await.unwrap().unwrap();
    pool.close().await.unwrap();
}
