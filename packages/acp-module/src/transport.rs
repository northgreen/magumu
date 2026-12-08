//! 换行JSON-RPC有界读取；外部进程stdout须通过官方信封类型校验。
use futures_util::io::AsyncRead;
use std::{
    io,
    pin::Pin,
    task::{Context, Poll},
};

/// 包含图片编码的单个协议帧上限。
pub const MAX_FRAME: usize = 16 * 1024 * 1024;

pub(crate) struct LimitedRead<R> {
    inner: R,
    pending: Vec<u8>,
    ready: Vec<u8>,
    offset: usize,
    strict: bool,
}
impl<R> LimitedRead<R> {
    pub(crate) fn new(inner: R) -> Self {
        Self {
            inner,
            pending: Vec::new(),
            ready: Vec::new(),
            offset: 0,
            strict: false,
        }
    }
    pub(crate) fn strict(inner: R) -> Self {
        Self {
            strict: true,
            ..Self::new(inner)
        }
    }
    fn accept(&mut self, bytes: &[u8]) -> io::Result<()> {
        for byte in bytes {
            self.pending.push(*byte);
            if self.pending.len() > MAX_FRAME {
                return Err(invalid("ACP frame limit exceeded"));
            }
            if *byte == b'\n' {
                if self.strict {
                    serde_json::from_slice::<
                        agent_client_protocol::RawJsonRpcMessage,
                    >(&self.pending)
                    .map_err(|_| {
                        invalid("ACP stdout is not a JSON-RPC frame")
                    })?;
                }
                self.ready.append(&mut self.pending);
            }
        }
        Ok(())
    }
}
impl<R: AsyncRead + Unpin> AsyncRead for LimitedRead<R> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &mut [u8],
    ) -> Poll<io::Result<usize>> {
        if buffer.is_empty() {
            return Poll::Ready(Ok(0));
        }
        loop {
            if self.offset < self.ready.len() {
                let count = buffer.len().min(self.ready.len() - self.offset);
                buffer[..count].copy_from_slice(
                    &self.ready[self.offset..self.offset + count],
                );
                self.offset += count;
                return Poll::Ready(Ok(count));
            }
            self.ready.clear();
            self.offset = 0;
            let mut chunk = [0_u8; 8192];
            match Pin::new(&mut self.inner).poll_read(cx, &mut chunk) {
                Poll::Ready(Ok(0)) if !self.pending.is_empty() => {
                    return Poll::Ready(Err(invalid("ACP truncated frame")));
                }
                Poll::Ready(Ok(0)) => return Poll::Ready(Ok(0)),
                Poll::Ready(Ok(count)) => self.accept(&chunk[..count])?,
                Poll::Ready(Err(error)) => return Poll::Ready(Err(error)),
                Poll::Pending => return Poll::Pending,
            }
        }
    }
}
fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
