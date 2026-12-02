//! 有界 Content-Length framing 和受管进程回收。
use super::{Failure, fail};
use crate::Result;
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
}
impl Transport {
    pub async fn spawn(
        settings: &super::Server,
        application: &crate::Application,
        run: crate::Id,
    ) -> Result<Self> {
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
        if let Some(pid) = child.id()
            && let Err(error) =
                crate::resources::child(application, run, pid).await
        {
            kill_group(&child);
            let _ = child.kill().await;
            let _ = child.wait().await;
            return Err(error);
        }
        let input =
            child.stdin.take().ok_or_else(|| fail(Failure::Protocol))?;
        let output =
            child.stdout.take().ok_or_else(|| fail(Failure::Protocol))?;
        Ok(Self {
            child,
            input,
            output: BufReader::new(output),
            next_id: 0,
        })
    }
    pub async fn send(&mut self, value: Value) -> Result<()> {
        let bytes = serde_json::to_vec(&value)?;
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
    pub async fn close(&mut self) -> Result<()> {
        kill_group(&self.child);
        self.child
            .kill()
            .await
            .map_err(|_| fail(Failure::Shutdown))?;
        self.child
            .wait()
            .await
            .map_err(|_| fail(Failure::Shutdown))?;
        Ok(())
    }
}
fn kill_group(child: &Child) {
    #[cfg(unix)]
    if let Some(pid) = child.id() {
        let _ = nix::sys::signal::killpg(
            nix::unistd::Pid::from_raw(pid as i32),
            nix::sys::signal::Signal::SIGKILL,
        );
    }
    #[cfg(not(unix))]
    let _ = child;
}
impl Drop for Transport {
    fn drop(&mut self) {
        kill_group(&self.child);
        let _ = self.child.start_kill();
    }
}
