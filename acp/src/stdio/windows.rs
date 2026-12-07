//! Windows同步标准句柄的异步拥有型投影；所有线程由端点关闭回执排空。
use super::windows_worker::{Completed, Request, Worker};
use std::{
    io,
    pin::Pin,
    rc::Rc,
    sync::Arc,
    task::{Context, Poll},
};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

struct Reader {
    worker: Arc<Worker>,
    bytes: Vec<u8>,
    offset: usize,
}
struct Writer(Arc<Worker>);
struct Owner {
    input: Arc<Worker>,
    output: Arc<Worker>,
}
impl AsyncRead for Reader {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        output: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if output.remaining() == 0 {
            return Poll::Ready(Ok(()));
        }
        if self.offset == self.bytes.len() {
            let completed =
                std::task::ready!(self.worker.poll(cx, || Request::Read))?;
            let Completed::Read(bytes) = completed else {
                return Poll::Ready(Err(io::Error::other("ACP读回执类型错误")));
            };
            self.bytes = bytes;
            self.offset = 0;
        }
        let count = output.remaining().min(self.bytes.len() - self.offset);
        output.put_slice(&self.bytes[self.offset..self.offset + count]);
        self.offset += count;
        Poll::Ready(Ok(()))
    }
}
impl AsyncWrite for Writer {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        if bytes.is_empty() {
            return Poll::Ready(Ok(0));
        }
        let completed = std::task::ready!(self.0.poll(cx, || {
            Request::Write(bytes[..bytes.len().min(65536)].to_vec())
        }))?;
        let Completed::Written(count) = completed else {
            return Poll::Ready(Err(io::Error::other("ACP写回执类型错误")));
        };
        Poll::Ready(Ok(count))
    }
    fn poll_flush(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
    ) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
    fn poll_shutdown(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
    ) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}
impl crate::endpoint::IoOwner for Owner {
    fn close(
        &self,
    ) -> magumu_run_controller::LocalFuture<magumu_run_controller::Result<()>>
    {
        let input = self.input.clone();
        let output = self.output.clone();
        Box::pin(async move {
            input.stop();
            output.stop();
            let (read, write) = tokio::join!(finish(&input), finish(&output));
            read.and(write).map_err(Into::into)
        })
    }
}
async fn finish(worker: &Worker) -> io::Result<()> {
    let mut failure = None;
    loop {
        if let Err(error) = worker.cancel() {
            failure.get_or_insert(error);
        }
        if let Some(joined) = worker.try_join() {
            joined?;
            return failure.map_or(Ok(()), Err);
        }
        // 周期重试覆盖CancelSynchronousIo与ReadFile/WriteFile提交之间的竞态。
        tokio::time::sleep(std::time::Duration::from_millis(1)).await;
    }
}
pub(super) fn open(
    app: &magumu_run_controller::Application,
) -> magumu_run_controller::Result<Rc<crate::endpoint::Endpoint>> {
    let input = Worker::standard(true)?;
    let output = Worker::standard(false)?;
    Ok(owned(app, input, output))
}
fn owned(
    app: &magumu_run_controller::Application,
    input: Arc<Worker>,
    output: Arc<Worker>,
) -> Rc<crate::endpoint::Endpoint> {
    let reader = Reader {
        worker: input.clone(),
        bytes: Vec::new(),
        offset: 0,
    };
    let writer = Writer(output.clone());
    crate::endpoint::Endpoint::streams_owned(
        app,
        Box::pin(reader),
        Box::pin(writer),
        Rc::new(Owner { input, output }),
    )
}

#[cfg(test)]
#[path = "windows/tests.rs"]
mod tests;
