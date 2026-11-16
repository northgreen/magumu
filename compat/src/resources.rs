use crate::{Error, LocalFuture, Result, Value};
use std::rc::Rc;
use tokio::sync::{Mutex, mpsc, oneshot};
use tokio_util::sync::CancellationToken;

/// A local task outlives cancelled waiters. Cancellation is cooperative and the
/// result is retained for repeated observers; caller teardown is not task abort.
#[derive(Clone)]
pub struct TaskHandle {
    cancel: CancellationToken,
    result: Rc<Mutex<TaskResult>>,
}
enum TaskResult {
    Pending(oneshot::Receiver<Result<Value>>),
    Done(Result<Value>),
}
impl TaskHandle {
    pub fn spawn<F>(run: F) -> Self
    where
        F: FnOnce(CancellationToken) -> LocalFuture<Result<Value>> + 'static,
    {
        let cancel = CancellationToken::new();
        let token = cancel.clone();
        let (tx, rx) = oneshot::channel();
        let worker = tokio::task::spawn_local(async move { run(token).await });
        tokio::task::spawn_local(async move {
            let result = worker
                .await
                .map_err(|e| Error::Panicked(e.to_string()))
                .and_then(|r| r);
            let _ = tx.send(result);
        });
        Self {
            cancel,
            result: Rc::new(Mutex::new(TaskResult::Pending(rx))),
        }
    }
    pub fn cancel(&self) {
        self.cancel.cancel();
    }
    pub async fn result(&self) -> Result<Value> {
        let mut state = self.result.lock().await;
        match &mut *state {
            TaskResult::Done(result) => result.clone(),
            TaskResult::Pending(rx) => {
                let result = rx.await.map_err(|_| Error::Closed)?;
                *state = TaskResult::Done(result.clone());
                result
            }
        }
    }
}
#[derive(Clone)]
pub struct StreamSender {
    tx: mpsc::Sender<Result<Value>>,
    cancel: CancellationToken,
}
#[derive(Clone)]
pub struct StreamHandle {
    rx: Rc<Mutex<mpsc::Receiver<Result<Value>>>>,
    cancel: CancellationToken,
}
impl StreamHandle {
    pub fn bounded(capacity: usize) -> Result<(StreamSender, Self)> {
        if capacity == 0 {
            return Err(Error::InvalidDefinition(
                "stream capacity must be positive".into(),
            ));
        }
        let (tx, rx) = mpsc::channel(capacity);
        let cancel = CancellationToken::new();
        Ok((
            StreamSender {
                tx,
                cancel: cancel.clone(),
            },
            Self {
                rx: Rc::new(Mutex::new(rx)),
                cancel,
            },
        ))
    }
    pub fn close(&self) {
        self.cancel.cancel();
    }
    pub async fn next(&self) -> Result<Option<Value>> {
        let mut rx = self.rx.lock().await;
        tokio::select! {biased; _ = self.cancel.cancelled()=>Ok(None),value=rx.recv()=>value.transpose()}
    }
}
impl StreamSender {
    pub async fn send(&self, value: Result<Value>) -> Result<()> {
        tokio::select! {biased; _ = self.cancel.cancelled()=>Err(Error::Closed),result=self.tx.send(value)=>result.map_err(|_|Error::Closed)}
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn cancellation_and_backpressure_are_observable() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let task = TaskHandle::spawn(|cancel| {
                    Box::pin(async move {
                        cancel.cancelled().await;
                        Ok(Value::String("cancelled".into()))
                    })
                });
                task.cancel();
                assert_eq!(task.result().await.unwrap().string().unwrap(), "cancelled");
                assert_eq!(task.result().await.unwrap().string().unwrap(), "cancelled");
                let (tx, stream) = StreamHandle::bounded(1).unwrap();
                tx.send(Ok(Value::Null)).await.unwrap();
                assert!(
                    tokio::time::timeout(
                        std::time::Duration::from_millis(5),
                        tx.send(Ok(Value::Null))
                    )
                    .await
                    .is_err()
                );
                assert!(matches!(stream.next().await.unwrap(), Some(Value::Null)));
                stream.close();
                assert!(stream.next().await.unwrap().is_none());
                assert!(matches!(tx.send(Ok(Value::Null)).await, Err(Error::Closed)));
            })
            .await;
    }
}
