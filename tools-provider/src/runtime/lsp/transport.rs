//! 有界Content-Length帧及真实进程回收，记账能力由宿主签发。
use super::{Failure, Server, fail};
use crate::resources::Accounting;
use crate::{Error, Result, resources::AccountingClient};
use composition_compat::portable::{CallContext, ServiceRef};
use serde_json::{Value, json};
use std::process::Stdio;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, ChildStdout, Command},
};
const LIMIT: usize = 4 * 1024 * 1024;

pub(super) struct Transport {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    next_id: u64,
    accounting: ServiceRef<Accounting>,
    closed: bool,
}
impl Transport {
    /// 创建及登记按整体排空，调用方在保存Transport后开始可取消握手。
    pub async fn spawn(
        settings: &Server,
        ctx: &CallContext,
        accounting: ServiceRef<Accounting>,
    ) -> Result<Self> {
        let client =
            AccountingClient::new(accounting.object.clone(), ctx.clone())?;
        let mut command = Command::new(&settings.program);
        command
            .args(&settings.args)
            .current_dir(&settings.workspace);
        command.env_clear();
        for key in [
            "PATH",
            "HOME",
            "USERPROFILE",
            "SystemRoot",
            "TMPDIR",
            "TEMP",
        ] {
            if let Some(value) = std::env::var_os(key) {
                command.env(key, value);
            }
        }
        command.stdin(Stdio::piped()).stdout(Stdio::piped());
        command.stderr(Stdio::null()).kill_on_drop(true);
        #[cfg(unix)]
        command.process_group(0);
        let mut child = command.spawn().map_err(|_| fail(Failure::Spawn))?;
        let pid = child.id().expect("刚启动进程拥有PID");
        let registered = client
            .child(pid)
            .await
            .map_err(Error::from)
            .and_then(|result| result);
        if let Err(error) = registered {
            super::super::process::terminate_group(pid).await;
            let _ = child.start_kill();
            let cpu = super::super::sampling::terminal_cpu(pid).await;
            if child.wait().await.is_ok() {
                client.finish(pid, cpu).await??;
            }
            return Err(error);
        }
        // 两个管道由上面的Stdio声明保证；所有后续错误经close回收。
        let input = child.stdin.take().expect("已请求stdin管道");
        let output = child.stdout.take().expect("已请求stdout管道");
        Ok(Self {
            child,
            input,
            output: BufReader::new(output),
            next_id: 0,
            accounting,
            closed: false,
        })
    }
    pub async fn send(&mut self, value: Value) -> Result<()> {
        let bytes =
            serde_json::to_vec(&value).map_err(|_| fail(Failure::Protocol))?;
        if bytes.len() > LIMIT {
            return Err(fail(Failure::Limit));
        }
        let header = format!("Content-Length: {}\r\n\r\n", bytes.len());
        self.input
            .write_all(header.as_bytes())
            .await
            .map_err(|_| fail(Failure::Crashed))?;
        self.input
            .write_all(&bytes)
            .await
            .map_err(|_| fail(Failure::Crashed))?;
        self.input.flush().await.map_err(|_| fail(Failure::Crashed))
    }
    pub async fn notify(&mut self, method: &str, params: Value) -> Result<()> {
        self.send(json!({"jsonrpc":"2.0", "method":method, "params":params}))
            .await
    }
    pub async fn request(
        &mut self,
        method: &str,
        params: Value,
    ) -> Result<u64> {
        self.next_id = self
            .next_id
            .checked_add(1)
            .ok_or_else(|| fail(Failure::Limit))?;
        let id = self.next_id;
        self.send(json!({"jsonrpc":"2.0", "id":id,
            "method":method, "params":params}))
            .await?;
        Ok(id)
    }
    pub async fn read(&mut self) -> Result<Value> {
        let mut length = None;
        let mut total = 0;
        loop {
            let mut line = Vec::new();
            let count = (&mut self.output)
                .take(8193)
                .read_until(b'\n', &mut line)
                .await
                .map_err(|_| fail(Failure::Crashed))?;
            if count == 0 {
                return Err(fail(Failure::Crashed));
            }
            total += count;
            if total > 8192 {
                return Err(fail(Failure::Limit));
            }
            if line == b"\r\n" {
                break;
            }
            let line = std::str::from_utf8(&line)
                .map_err(|_| fail(Failure::Protocol))?;
            let (key, value) = line
                .split_once(':')
                .ok_or_else(|| fail(Failure::Protocol))?;
            if key.eq_ignore_ascii_case("Content-Length") {
                if length.is_some() {
                    return Err(fail(Failure::Protocol));
                }
                length = Some(
                    value
                        .trim()
                        .parse::<usize>()
                        .map_err(|_| fail(Failure::Protocol))?,
                );
            }
        }
        let length = length.ok_or_else(|| fail(Failure::Protocol))?;
        if length > LIMIT {
            return Err(fail(Failure::Limit));
        }
        let mut bytes = vec![0; length];
        self.output
            .read_exact(&mut bytes)
            .await
            .map_err(|_| fail(Failure::Crashed))?;
        let value: Value = serde_json::from_slice(&bytes)
            .map_err(|_| fail(Failure::Protocol))?;
        if value["jsonrpc"] != "2.0" {
            return Err(fail(Failure::Protocol));
        }
        Ok(value)
    }
    /// 先杀进程树、采终态、reap，再以当前真实上下文完成登记核销。
    pub async fn close(&mut self, ctx: &CallContext) -> Result<()> {
        if self.closed {
            return Ok(());
        }
        let pid = self.child.id();
        if let Some(pid) = pid {
            super::super::process::terminate_group(pid).await;
        }
        let _ = self.child.start_kill();
        let cpu = match pid {
            Some(pid) => super::super::sampling::terminal_cpu(pid).await,
            None => None,
        };
        self.child
            .wait()
            .await
            .map_err(|_| fail(Failure::Shutdown))?;
        self.closed = true;
        let recorded = match pid {
            Some(pid) => {
                AccountingClient::new(
                    self.accounting.object.clone(),
                    ctx.clone(),
                )?
                .finish(pid, cpu)
                .await?
            }
            None => Ok(()),
        };
        recorded
    }
}
impl Drop for Transport {
    fn drop(&mut self) {
        // 宿主须先close；异常丢弃时仍立即阻止进程树继续运行。
        #[cfg(unix)]
        if let Some(pid) = self.child.id() {
            let _ = nix::sys::signal::killpg(
                nix::unistd::Pid::from_raw(pid as i32),
                nix::sys::signal::Signal::SIGKILL,
            );
        }
        if !self.closed {
            let _ = self.child.start_kill();
        }
    }
}
