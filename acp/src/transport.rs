//! 换行 JSON-RPC 的有界读取；先限制字节，再交给官方 SDK 解码。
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
    line: usize,
}

impl<R> LimitedRead<R> {
    pub(crate) fn new(inner: R) -> Self {
        Self { inner, line: 0 }
    }
}

impl<R: AsyncRead + Unpin> AsyncRead for LimitedRead<R> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &mut [u8],
    ) -> Poll<io::Result<usize>> {
        let limit = buffer.len().min(MAX_FRAME + 1 - self.line);
        let count = match Pin::new(&mut self.inner).poll_read(cx, &mut buffer[..limit]) {
            Poll::Ready(Ok(count)) => count,
            result => return result,
        };
        for byte in &buffer[..count] {
            if *byte == b'\n' {
                self.line = 0;
            } else {
                self.line += 1;
            }
            if self.line > MAX_FRAME {
                return Poll::Ready(Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "ACP frame limit exceeded",
                )));
            }
        }
        Poll::Ready(Ok(count))
    }
}
