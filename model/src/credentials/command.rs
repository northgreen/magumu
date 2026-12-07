//! 私有凭据子进程：输出有界，取消/超时先终止进程组再回收。
use super::*;
use std::process::Stdio;
use tokio::io::AsyncReadExt;

struct Process {
    child: tokio::process::Child,
    pid: Option<u32>,
}
impl Process {
    async fn stop(&mut self) {
        terminate(self.pid).await;
        let _ = self.child.start_kill();
        let _ = self.child.wait().await;
        self.pid = None;
    }
}
impl Drop for Process {
    fn drop(&mut self) {
        // future被宿主异常丢弃时仍终止Unix进程树；Child由Tokio回收。
        #[cfg(unix)]
        kill_group(self.pid);
    }
}
#[cfg(unix)]
fn kill_group(pid: Option<u32>) {
    if let Some(pid) = pid {
        let _ = nix::sys::signal::killpg(
            nix::unistd::Pid::from_raw(pid as i32),
            nix::sys::signal::Signal::SIGKILL,
        );
    }
}
async fn terminate(pid: Option<u32>) {
    #[cfg(unix)]
    kill_group(pid);
    #[cfg(windows)]
    if let Some(pid) = pid {
        let _ = tokio::process::Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .await;
    }
}

pub(super) async fn acquire(
    settings: &CredentialCommand,
    cancel: &CancellationToken,
) -> Result<String> {
    if cancel.is_cancelled() {
        return Err(Error::Cancelled);
    }
    let mut command = tokio::process::Command::new(&settings.argv[0]);
    command
        .args(&settings.argv[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(unix)]
    command.process_group(0);
    let child = command
        .spawn()
        .map_err(|_| failure(CredentialFailure::Spawn))?;
    let mut process = Process {
        pid: child.id(),
        child,
    };
    let result = tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(Error::Cancelled),
        result = tokio::time::timeout(
            std::time::Duration::from_millis(settings.timeout_ms),
            collect(&mut process.child),
        ) => {
            result.unwrap_or_else(|_| Err(failure(CredentialFailure::Timeout)))
        },
    };
    // 也回收成功命令遗留的后台子孙；输出持管道的子孙受同一时限约束。
    process.stop().await;
    result
}
async fn collect(child: &mut tokio::process::Child) -> Result<String> {
    let mut output = Vec::new();
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| failure(CredentialFailure::Read))?;
    stdout
        .take(16385)
        .read_to_end(&mut output)
        .await
        .map_err(|_| failure(CredentialFailure::Read))?;
    if output.len() > 16384 {
        return Err(failure(CredentialFailure::OutputLimit));
    }
    let status = child
        .wait()
        .await
        .map_err(|_| failure(CredentialFailure::Read))?;
    if !status.success() {
        return Err(failure(CredentialFailure::Exit));
    }
    let value = String::from_utf8(output)
        .map_err(|_| failure(CredentialFailure::InvalidValue))?;
    Ok(value.trim_end_matches(['\r', '\n']).to_owned())
}
