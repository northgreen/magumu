//! 计算不依赖 Tokio reactor；每次调用的线程在取消与返回前都必须回收
use crate::{Engine, Request, document::Document, foreign, project_with};
use composition_compat::Result;
use std::{
    future::Future,
    io::Write,
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    task::{Context, Poll, Waker},
};
mod thread;

// 计算线程不能超出模块代码租约；不保存跨调用存活的后台线程或私有 runtime
static ACTIVE: AtomicUsize = AtomicUsize::new(0);
struct Permit;
impl Drop for Permit {
    fn drop(&mut self) {
        ACTIVE.fetch_sub(1, Ordering::AcqRel);
    }
}
struct Worker(Option<thread::Thread>);
impl Drop for Worker {
    fn drop(&mut self) {
        if let Some(thread) = self.0.take() {
            thread.join();
        }
    }
}
struct Counter(usize);
impl Write for Counter {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0 = self.0.saturating_add(bytes.len());
        if self.0 > 8_388_608 {
            return Err(std::io::Error::other("内容超过8MiB"));
        }
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
pub(super) async fn project(
    request: Request,
    engine: Engine,
) -> Result<Document> {
    run(move || {
        let engine = engine.lock().expect("presenter highlight engine");
        let document =
            project_with(&request.execution, request.mode, |source, name| {
                crate::highlight::code_with(&engine, source, name)
            });
        serde_json::to_writer(&mut Counter(0), &document)
            .map(|_| document)
            .map_err(foreign)
    })
    .await
}
// 不使用 Tokio oneshot：其 poll 会在宿主线程初始化模块的 runtime TLS，
// glibc 将为尚未执行的 TLS 析构器保留整个动态映像。
struct Completion<T> {
    result: Option<Result<T>>,
    waker: Option<Waker>,
}
struct Receive<T>(Arc<Mutex<Completion<T>>>);
impl<T> Future for Receive<T> {
    type Output = Result<T>;
    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let mut state = self.0.lock().expect("presenter completion");
        if let Some(result) = state.result.take() {
            return Poll::Ready(result);
        }
        state.waker = Some(cx.waker().clone());
        Poll::Pending
    }
}
pub(crate) async fn run<T: Send + 'static>(
    compute: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    ACTIVE
        .fetch_update(Ordering::AcqRel, Ordering::Acquire, |active| {
            (active < 4).then_some(active + 1)
        })
        .map_err(|_| {
            foreign("工具展示任务繁忙，请稍后重试或按 F5 查看原始输出")
        })?;
    let permit = Arc::new(Permit);
    let state = Arc::new(Mutex::new(Completion {
        result: None,
        waker: None,
    }));
    let receiver = Receive(state.clone());
    let thread_permit = permit.clone();
    let thread = thread::Thread::spawn(move || {
        let _permit = thread_permit;
        let result =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(compute))
                .unwrap_or_else(|_| {
                    Err(foreign("工具展示渲染异常，请按 F5 查看原始输出"))
                });
        let waker = {
            let mut state = state.lock().expect("presenter completion");
            state.result = Some(result);
            state.waker.take()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
    })
    .map_err(foreign)?;
    drop(permit);
    let worker = Worker(Some(thread));
    let result = receiver.await;
    drop(worker);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        future::Future,
        task::{Context, Poll, Waker},
    };

    async fn completion_wakes_and_panics_release_capacity() {
        // 真实 await 验证唤醒，不能仅用 noop waker 手动轮询冒充调度。
        assert_eq!(run(|| Ok(42)).await.unwrap(), 42);
        let result = run::<()>(|| panic!("presenter test panic")).await;
        assert!(matches!(
            result,
            Err(composition_compat::Error::InvalidOperation(_))
        ));
        assert_eq!(ACTIVE.load(Ordering::Acquire), 0);
    }

    #[tokio::test]
    async fn cancellation_drains_workers_and_capacity_and_cache_are_reclaimed()
    {
        completion_wakes_and_panics_release_capacity().await;
        let mut workers = Vec::new();
        let mut releases = Vec::new();
        let finished = Arc::new(AtomicUsize::new(0));
        let mut context = Context::from_waker(Waker::noop());
        for _ in 0..4 {
            let (started, observed) = std::sync::mpsc::channel();
            let (release, wait) = std::sync::mpsc::channel();
            let finished = finished.clone();
            let mut worker = Box::pin(run(move || {
                started.send(()).unwrap();
                wait.recv().unwrap();
                finished.fetch_add(1, Ordering::AcqRel);
                Ok(())
            }));
            assert!(worker.as_mut().poll(&mut context).is_pending());
            observed.recv().unwrap();
            workers.push(worker);
            releases.push(release);
        }
        let mut extra = Box::pin(run(|| Ok(())));
        assert!(matches!(
            extra.as_mut().poll(&mut context),
            Poll::Ready(Err(composition_compat::Error::InvalidOperation(_)))
        ));
        assert_eq!(finished.load(Ordering::Acquire), 0);
        for release in releases {
            release.send(()).unwrap();
        }
        // 丢弃全部已接受调用；返回 Drop 后线程与容量都必须已回收
        drop(workers);
        assert_eq!(finished.load(Ordering::Acquire), 4);
        assert_eq!(ACTIVE.load(Ordering::Acquire), 0);

        let presenter = crate::ToolPresenter::default();
        let weak = Arc::downgrade(&presenter.engine);
        let execution = serde_json::from_value(serde_json::json!({
            "tool_session": null,
            "tool_generation": 1,
            "approval": null,
            "id": "call",
            "run": 1,
            "agent": 2,
            "name": "fs.read",
            "arguments": {"path": "absent.rs"},
            "state": "completed",
            "output": {"content": "fn main() {}"},
            "error": null,
            "progress": "",
            "started_ms": 1,
            "finished_ms": 2,
        }))
        .unwrap();
        let request = Request {
            version: 1,
            mode: crate::Mode::Detail,
            content_version: "cache".into(),
            execution,
        };
        presenter.project(request.clone()).await.unwrap();
        let mut oversized = request;
        oversized.execution.output = Some(serde_json::json!({
            "content":"a".repeat(8_388_608),
        }));
        assert!(matches!(
            presenter.project(oversized).await,
            Err(composition_compat::Error::InvalidOperation(_))
        ));
        drop(presenter);
        assert!(weak.upgrade().is_none(), "组件不能把着色缓存留在模块静态表");
        assert_eq!(ACTIVE.load(Ordering::Acquire), 0);
    }
}
