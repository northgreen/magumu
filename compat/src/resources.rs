//! 本地任务与有界流；取消是合作式信号，接收关闭优先于已排队数据
use crate::{Error, LocalFuture, Result, Value};
use std::rc::Rc;
use tokio::sync::{Mutex, mpsc, oneshot};
use tokio_util::sync::CancellationToken;

/// 取消等待不终止的本地任务；结果缓存供重复观察，取消由任务自行响应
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
    /// 在当前LocalSet启动任务，传入合作取消token；panic保留为Panicked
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
    /// 发出取消意图，不abort任务也不证明其已完成
    pub fn cancel(&self) {
        self.cancel.cancel();
    }
    /// 等待并克隆缓存结果；取消本次等待不消费其他观察者的结果
    pub async fn result(&self) -> Result<Value> {
        // 异步锁串行接收唯一oneshot；取消等待会释放锁但保留Pending接收器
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
/// 有界流发送端；满时背压，关闭后发送返回Closed
#[derive(Clone)]
pub struct StreamSender {
    tx: mpsc::Sender<Result<Value>>,
    cancel: CancellationToken,
}
/// 共享单一接收队列的本地流；克隆不复制或广播消息
#[derive(Clone)]
pub struct StreamHandle {
    rx: Rc<Mutex<mpsc::Receiver<Result<Value>>>>,
    cancel: CancellationToken,
}
impl StreamHandle {
    /// 建立正容量队列；容量为零返回InvalidDefinition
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
    /// 同步关闭信号，唤醒所有等待者；接收优先结束而不排空缓存
    pub fn close(&self) {
        self.cancel.cancel();
    }
    /// 串行读取下一条，关闭/发送端耗尽返回None，队列内业务错误原样返回
    pub async fn next(&self) -> Result<Option<Value>> {
        let mut rx = self.rx.lock().await;
        tokio::select! {
            biased;
            _ = self.cancel.cancelled() => Ok(None),
            value = rx.recv() => value.transpose(),
        }
    }
}
impl StreamSender {
    /// 带背压发送值或业务错误，关闭优先返回Closed；取消等待不入队
    pub async fn send(&self, value: Result<Value>) -> Result<()> {
        tokio::select! {
            biased;
            _ = self.cancel.cancelled() => Err(Error::Closed),
            result = self.tx.send(value) => result.map_err(|_| Error::Closed),
        }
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
                assert_eq!(
                    task.result().await.unwrap().string().unwrap(),
                    "cancelled"
                );
                assert_eq!(
                    task.result().await.unwrap().string().unwrap(),
                    "cancelled"
                );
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
                assert!(matches!(
                    stream.next().await.unwrap(),
                    Some(Value::Null)
                ));
                stream.close();
                assert!(stream.next().await.unwrap().is_none());
                assert!(matches!(
                    tx.send(Ok(Value::Null)).await,
                    Err(Error::Closed)
                ));
            })
            .await;
    }
}
