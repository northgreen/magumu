//! Close回执待定阶段取消仍保留接收方，并在恢复后完成真实join。
use super::*;
use crate::{Definition, Effect, Interfaces, Loader, Value};
use composition_core::{Runtime, View};
use std::{
    cell::RefCell,
    rc::Rc,
    sync::{Arc, atomic::AtomicUsize},
    time::Duration,
};
struct BlockingDrop {
    entered: Option<oneshot::Sender<()>>,
    release: std::sync::mpsc::Receiver<()>,
    owner: ThreadId,
    finished: Arc<AtomicUsize>,
}
impl Drop for BlockingDrop {
    fn drop(&mut self) {
        assert_eq!(thread::current().id(), self.owner);
        if let Some(entered) = self.entered.take() {
            let _ = entered.send(());
        }
        let _ = self.release.recv_timeout(Duration::from_secs(5));
        self.finished.fetch_add(1, Ordering::SeqCst);
    }
}
#[tokio::test]
async fn cancelled_close_reply_resumes_after_domain_object_drop() {
    tokio::task::LocalSet::new().run_until(async {
        let executor = LocalExecutor::new();
        let saved = Rc::new(RefCell::new(None));
        let slot = saved.clone();
        let loader = Loader::new(executor.clone(), Interfaces::default());
        let component = loader.native(Definition { name: "close-cancel-owner".into(), backend: "native".into(),
            source: String::new(), inject: vec![], provide: vec![] }, move |context, _| {
            *slot.borrow_mut() = Some(context);
            Box::pin(async { Ok(Effect::read(Value::Null)) })
        }).unwrap();
        let runtime = Runtime::new_local();
        runtime.insert(component, View::default()).await.unwrap();
        runtime.settle().await.unwrap();
        let context = saved.borrow_mut().take().unwrap();
        let mut pool = WorkerPool::start(WorkerSettings { workers: 1, ..WorkerSettings::default() })
            .await.unwrap();
        let dispatcher = pool.domains().next().unwrap().dispatcher();
        let (entered, waiting) = oneshot::channel();
        let (release, blocked) = std::sync::mpsc::channel();
        let finished = Arc::new(AtomicUsize::new(0));
        let dropped = finished.clone();
        let endpoint = context.execute(dispatcher, move |executor| Box::pin(async move {
            let resource = Rc::new(BlockingDrop { entered: Some(entered), release: blocked,
                owner: thread::current().id(), finished: dropped });
            let endpoint = executor.endpoint(move |_, _| {
                let _resource = resource.clone();
                Box::pin(async { Ok(Effect::read(Value::Null)) })
            })?;
            Ok(Effect::read(Value::Handle(endpoint)))
        })).await.unwrap();
        runtime.shutdown().await.unwrap();
        {
            let mut close = Box::pin(pool.close());
            tokio::select! {
                result = &mut close => panic!("close completed before domain Drop: {result:?}"),
                result = waiting => result.unwrap(),
            }
            drop(close);
        }
        assert_eq!(finished.load(Ordering::SeqCst), 0);
        assert!(pool.workers[0].closing.is_some());
        assert!(!pool.workers[0].closed);
        release.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(3), pool.close()).await.unwrap().unwrap();
        assert_eq!(finished.load(Ordering::SeqCst), 1);
        assert_eq!(pool.domains().len(), 0);
        drop(endpoint);
        executor.close().await.unwrap();
    }).await;
}
