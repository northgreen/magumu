//! 故障域保持真实残余；进程隔离避免让故障线程污染其他测试。
use composition_compat::*;
use composition_core::{Runtime, View};
use std::{
    cell::RefCell,
    process::Command,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

#[test]
fn faulted_domain_subprocess() {
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "async_undo_failure_child", "--nocapture"])
        .env("COMPAT_WORKER_FAULT_CHILD", "1")
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            assert!(status.success());
            return;
        }
        if Instant::now() >= deadline {
            child.kill().unwrap();
            let _ = child.wait();
            panic!("faulted worker subprocess timed out");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}
struct Guard(Arc<AtomicUsize>);
impl Drop for Guard {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}
#[tokio::test]
async fn async_undo_failure_child() {
    if std::env::var_os("COMPAT_WORKER_FAULT_CHILD").is_none() {
        return;
    }
    tokio::task::LocalSet::new().run_until(async {
        let executor = LocalExecutor::new();
        let slot = Rc::new(RefCell::new(None));
        let saved = slot.clone();
        let loader = Loader::new(executor.clone(), Interfaces::default());
        let component = loader.native(Definition { name: "fault-owner".into(), backend: "native".into(),
            source: String::new(), inject: vec![], provide: vec![] }, move |context, _| {
            *saved.borrow_mut() = Some(context);
            Box::pin(async { Ok(Effect::read(Value::Null)) })
        }).unwrap();
        let runtime = Runtime::new_local();
        runtime.insert(component, View::default()).await.unwrap();
        runtime.settle().await.unwrap();
        let context = slot.borrow_mut().take().unwrap();
        let mut pool = WorkerPool::start(WorkerSettings { workers: 1,
            ..WorkerSettings::default() }).await.unwrap();
        let domain = pool.domains().next().unwrap().clone();
        let guard_drops = Arc::new(AtomicUsize::new(0));
        pool.keep_alive(Guard(guard_drops.clone()));
        let panic = domain.dispatcher().execute(context.clone(), |_| Box::pin(async {
            panic!("injected local handler panic");
        })).await;
        assert!(matches!(panic, Err(Error::Panicked(message))
            if message.contains("injected local handler panic")));
        let undos = Arc::new(AtomicUsize::new(0));
        let invoked = undos.clone();
        let owner = domain.thread_id();
        context.execute(domain.dispatcher(), move |_| Box::pin(async move {
            assert_eq!(std::thread::current().id(), owner);
            let resource = Rc::new(());
            Ok(Effect::new(Value::Null, Box::new(move |context| Box::pin(async move {
                assert!(context.is_cleanup());
                tokio::task::yield_now().await;
                assert_eq!(std::thread::current().id(), owner);
                drop(resource);
                invoked.fetch_add(1, Ordering::SeqCst);
                Err(Error::Script("injected async undo failure".into()))
            }))))
        })).await.unwrap();
        assert!(matches!(runtime.shutdown().await, Err(composition_core::Error::Faulted(_))));
        let snapshot = runtime.status().await.unwrap();
        assert!(snapshot.fibers.iter().any(|fiber|
            fiber.state == composition_core::FiberState::Faulted
            && fiber.failed_effect.is_some()));
        for _ in 0..2 {
            assert!(matches!(pool.close().await, Err(Error::ResidualEffects(count)) if count >= 2));
            assert_eq!(pool.domains().len(), 1);
            assert_eq!(guard_drops.load(Ordering::SeqCst), 0);
            assert_eq!(undos.load(Ordering::SeqCst), 1);
        }
        // 故障域保留至子进程结束；没有生产强制清空或重试FnOnce。
    }).await;
}
