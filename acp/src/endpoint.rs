//! 宿主拥有传输与进程责任；DLL 仅能交换有界字节及请求关闭。
use magumu_acp_protocol::{ByteTransport, Packet};
use magumu_run_controller::LocalFuture;
use magumu_session_api::{Error, Result};
use std::{pin::Pin, rc::Rc};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio_util::sync::CancellationToken;

type Reader = Pin<Box<dyn AsyncRead>>;
type Writer = Pin<Box<dyn AsyncWrite>>;
#[cfg(windows)]
pub(crate) trait IoOwner {
    fn close(&self) -> LocalFuture<Result<()>>;
}
struct Io {
    reader: Reader,
    writer: Writer,
}
struct Child {
    process: tokio::process::Child,
    lease: magumu_run_controller::resources::ExternalChild,
    stderr: tokio::task::JoinHandle<()>,
    pid: u32,
}
/// 端点随原 Application 取消，close 等待真实回执。
#[derive(Clone)]
pub struct Endpoint(Rc<State>);
struct State {
    io: tokio::sync::Mutex<Io>,
    child: tokio::sync::Mutex<Option<Child>>,
    stop: CancellationToken,
    parent: CancellationToken,
    #[cfg(windows)]
    owner: Option<Rc<dyn IoOwner>>,
}
impl Endpoint {
    /// 注入可信宿主已拥有的管道；用于 stdio 与回环验收。
    pub fn streams(
        app: &magumu_run_controller::Application,
        reader: Reader,
        writer: Writer,
    ) -> Rc<Self> {
        Rc::new(Self(Rc::new(State {
            io: tokio::sync::Mutex::new(Io { reader, writer }),
            child: tokio::sync::Mutex::new(None),
            stop: CancellationToken::new(),
            parent: app.cancellation(),
            #[cfg(windows)]
            owner: None,
        })))
    }
    /// Windows IO工作线程与字节端点共享同一受管关闭回执。
    #[cfg(windows)]
    pub(crate) fn streams_owned(
        app: &magumu_run_controller::Application,
        reader: Reader,
        writer: Writer,
        owner: Rc<dyn IoOwner>,
    ) -> Rc<Self> {
        Rc::new(Self(Rc::new(State {
            io: tokio::sync::Mutex::new(Io { reader, writer }),
            child: tokio::sync::Mutex::new(None),
            stop: CancellationToken::new(),
            parent: app.cancellation(),
            owner: Some(owner),
        })))
    }
    /// 仅消费受信 argv，登记真实 Run 的子进程责任。
    pub async fn spawn(
        app: &magumu_run_controller::Application,
        config: &magumu_run_controller::external::ExternalAgent,
        input: &magumu_run_controller::components::execution::Input,
    ) -> Result<Rc<Self>> {
        use std::process::Stdio;
        let mut command = tokio::process::Command::new(&config.program);
        command
            .args(&config.args)
            .env_clear()
            .current_dir(
                std::path::PathBuf::try_from(input.workspace.clone())
                    .map_err(foreign)?,
            )
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        for (target, source) in &config.env {
            let value = std::env::var_os(source).ok_or_else(|| {
                Error::Configuration("外部Agent显式环境引用缺失".into())
            })?;
            command.env(target, value);
        }
        #[cfg(unix)]
        command.process_group(0);
        let mut process = command.spawn()?;
        let pid = process
            .id()
            .ok_or_else(|| Error::Protocol("子进程无PID".into()))?;
        let lease = match magumu_run_controller::resources::external_child(
            app, input.run, pid,
        )
        .await
        {
            Ok(lease) => lease,
            Err(error) => {
                let _ = process.start_kill();
                process.wait().await?;
                return Err(error);
            }
        };
        let reader = Box::pin(
            process
                .stdout
                .take()
                .ok_or_else(|| Error::Protocol("子进程无stdout".into()))?,
        );
        let writer = Box::pin(
            process
                .stdin
                .take()
                .ok_or_else(|| Error::Protocol("子进程无stdin".into()))?,
        );
        let mut stderr = process
            .stderr
            .take()
            .ok_or_else(|| Error::Protocol("子进程无stderr".into()))?;
        let drain = tokio::task::spawn_local(async move {
            let mut bytes = [0; 4096];
            while let Ok(count) = stderr.read(&mut bytes).await {
                if count == 0 {
                    break;
                }
            }
        });
        Ok(Rc::new(Self(Rc::new(State {
            io: tokio::sync::Mutex::new(Io { reader, writer }),
            child: tokio::sync::Mutex::new(Some(Child {
                process,
                lease,
                stderr: drain,
                pid,
            })),
            stop: CancellationToken::new(),
            parent: app.cancellation(),
            #[cfg(windows)]
            owner: None,
        }))))
    }
}
impl ByteTransport for Endpoint {
    fn exchange(&self, bytes: Vec<u8>) -> LocalFuture<Result<Packet>> {
        let state = self.0.clone();
        Box::pin(async move {
            if bytes.len() > 65536 {
                return Err(Error::Protocol("ACP交换字节超限".into()));
            }
            let operation = async {
                let mut io = state.io.lock().await;
                io.writer.write_all(&bytes).await?;
                io.writer.flush().await?;
                let mut bytes = vec![0; 65536];
                match tokio::time::timeout(
                    std::time::Duration::from_millis(5),
                    io.reader.read(&mut bytes),
                )
                .await
                {
                    Ok(result) => {
                        let count = result?;
                        bytes.truncate(count);
                        Ok(Packet {
                            bytes: composition_compat::Bytes(bytes),
                            eof: count == 0,
                        })
                    }
                    Err(_) => Ok(Packet {
                        bytes: composition_compat::Bytes(Vec::new()),
                        eof: false,
                    }),
                }
            };
            tokio::select! {
                biased;
                _ = state.stop.cancelled() => Ok(Packet {bytes: composition_compat::Bytes(Vec::new()), eof: true}),
                _ = state.parent.cancelled() => Ok(Packet {bytes: composition_compat::Bytes(Vec::new()), eof: true}),
                result = operation => result,
            }
        })
    }
    fn close(&self) -> LocalFuture<Result<()>> {
        let state = self.0.clone();
        Box::pin(async move {
            state.stop.cancel();
            #[cfg(windows)]
            if let Some(owner) = &state.owner {
                owner.close().await?;
            }
            let mut child = state.child.lock().await;
            if let Some(mut child) = child.take() {
                #[cfg(unix)]
                // SAFETY: 独立 argv 子进程组归本端点所有。
                unsafe {
                    libc::kill(-(child.pid as i32), libc::SIGKILL);
                }
                #[cfg(windows)]
                {
                    let _ = tokio::process::Command::new("taskkill")
                        .args(["/PID", &child.pid.to_string(), "/T", "/F"])
                        .status()
                        .await?;
                }
                let _ = child.process.start_kill();
                let reaped = child.lease.reap(&mut child.process).await;
                child.stderr.await.map_err(foreign)?;
                reaped?;
            }
            Ok(())
        })
    }
}
fn foreign(error: impl std::fmt::Display) -> Error {
    Error::Protocol(error.to_string())
}
