//! 可取消的宿主 stdio；没有 Tokio 的永久 blocking stdin 线程。
#[cfg(windows)]
mod windows;
#[cfg(windows)]
mod windows_worker;
#[cfg(unix)]
mod unix {
    use std::{
        io,
        os::fd::{AsRawFd, FromRawFd, OwnedFd},
        pin::Pin,
        task::{Context, Poll},
    };
    use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
    pub struct Fd {
        fd: tokio::io::unix::AsyncFd<OwnedFd>,
        flags: i32,
    }
    impl Fd {
        pub fn new(source: i32) -> io::Result<Self> {
            // SAFETY: dup 创建独立所有权，flags 在 Drop 恢复。
            let raw = unsafe { libc::dup(source) };
            if raw < 0 {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: raw 是 dup 返回的新描述符，所有权转交 fd。
            let fd = unsafe { OwnedFd::from_raw_fd(raw) };
            // SAFETY: raw is the live duplicate owned by fd; F_GETFL only
            // reads descriptor flags.
            let flags = unsafe { libc::fcntl(raw, libc::F_GETFL) };
            // SAFETY: the duplicate is live; F_SETFL only changes shared
            // open-file-description flags.
            if flags < 0
                || unsafe {
                    libc::fcntl(raw, libc::F_SETFL, flags | libc::O_NONBLOCK)
                } < 0
            {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: 独占重复句柄，已设置 O_NONBLOCK；Drop 恢复原标志。
            match unsafe { tokio::io::unix::AsyncFd::register(fd) } {
                Ok(fd) => Ok(Self { fd, flags }),
                Err(error) => {
                    unsafe {
                        libc::fcntl(source, libc::F_SETFL, flags);
                    }
                    Err(error.into())
                }
            }
        }
    }
    impl Drop for Fd {
        fn drop(&mut self) {
            // SAFETY: self.fd owns a live descriptor; restoring its original
            // flags does not outlive the OwnedFd.
            unsafe {
                libc::fcntl(self.fd.as_raw_fd(), libc::F_SETFL, self.flags);
            }
        }
    }
    impl AsyncRead for Fd {
        fn poll_read(
            self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            output: &mut ReadBuf<'_>,
        ) -> Poll<io::Result<()>> {
            loop {
                let mut ready = std::task::ready!(self.fd.poll_read_ready(cx))?;
                let bytes = output.initialize_unfilled();
                match ready.try_io(|fd| {
                    // SAFETY: fd is the live AsyncFd-owned descriptor and
                    // bytes is a writable initialized buffer for this call.
                    let count = unsafe {
                        libc::read(
                            fd.as_raw_fd(),
                            bytes.as_mut_ptr().cast(),
                            bytes.len(),
                        )
                    };
                    if count < 0 {
                        Err(io::Error::last_os_error())
                    } else {
                        Ok(count as usize)
                    }
                }) {
                    Ok(result) => {
                        output.advance(result?);
                        return Poll::Ready(Ok(()));
                    }
                    Err(_) => continue,
                }
            }
        }
    }
    impl AsyncWrite for Fd {
        fn poll_write(
            self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            bytes: &[u8],
        ) -> Poll<io::Result<usize>> {
            loop {
                let mut ready =
                    std::task::ready!(self.fd.poll_write_ready(cx))?;
                match ready.try_io(|fd| {
                    // SAFETY: fd is the live AsyncFd-owned descriptor and
                    // bytes points to initialized readable bytes for this call.
                    let count = unsafe {
                        libc::write(
                            fd.as_raw_fd(),
                            bytes.as_ptr().cast(),
                            bytes.len(),
                        )
                    };
                    if count < 0 {
                        Err(io::Error::last_os_error())
                    } else {
                        Ok(count as usize)
                    }
                }) {
                    Ok(result) => return Poll::Ready(result),
                    Err(_) => continue,
                }
            }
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
}
/// 领取一次可唤醒端点；平台缺失明确返回错误。
pub fn open(
    app: &magumu_run_controller::Application,
) -> magumu_run_controller::Result<std::rc::Rc<crate::endpoint::Endpoint>> {
    #[cfg(unix)]
    {
        Ok(crate::endpoint::Endpoint::streams(
            app,
            Box::pin(unix::Fd::new(0)?),
            Box::pin(unix::Fd::new(1)?),
        ))
    }
    #[cfg(windows)]
    {
        windows::open(app)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = app;
        Err(magumu_run_controller::Error::Configuration(
            "此平台尚无可取消ACP stdio传输".into(),
        ))
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::unix::Fd;
    use magumu_acp_protocol::ByteTransport;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

    #[tokio::test]
    async fn silent_stdio_wakes_on_parent_close_and_restores_flags() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let mut descriptors = [0; 2];
                // SAFETY: 两个新建管道句柄分别交给 OwnedFd。
                assert_eq!(unsafe { libc::pipe(descriptors.as_mut_ptr()) }, 0);
                let read = unsafe { OwnedFd::from_raw_fd(descriptors[0]) };
                let write = unsafe { OwnedFd::from_raw_fd(descriptors[1]) };
                let flags =
                    unsafe { libc::fcntl(read.as_raw_fd(), libc::F_GETFL) };
                let app = magumu_run_controller::Application::new();
                app.start().await.unwrap();
                let endpoint = crate::endpoint::Endpoint::streams(
                    &app,
                    Box::pin(Fd::new(read.as_raw_fd()).unwrap()),
                    Box::pin(tokio::io::sink()),
                );
                let exchanged = endpoint.exchange(vec![]);
                let close = async {
                    tokio::task::yield_now().await;
                    app.shutdown().await.unwrap();
                };
                let (packet, ()) = tokio::time::timeout(
                    std::time::Duration::from_secs(2),
                    async { tokio::join!(exchanged, close) },
                )
                .await
                .unwrap();
                assert!(packet.unwrap().eof);
                endpoint.close().await.unwrap();
                drop(endpoint);
                assert_eq!(
                    // SAFETY: read is a live test-owned pipe descriptor;
                    // F_GETFL only reads flags.
                    unsafe { libc::fcntl(read.as_raw_fd(), libc::F_GETFL) },
                    flags
                );
                assert_eq!(app.executor().live_endpoints(), 0);
                drop(write);
            })
            .await;
    }
}
