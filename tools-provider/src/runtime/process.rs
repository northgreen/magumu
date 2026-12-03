//! 工具进程执行、有界采集与真实回收；记账能力由外围签发。
use super::ToolContext;
use crate::{Error, Result, resources::AccountingClient};
use serde_json::{Value, json};
use tokio::io::AsyncReadExt;

pub(super) async fn execute(ctx: ToolContext, args: Value) -> Result<Value> {
    ctx.cancelled()?;
    let mut command =
        tokio::process::Command::new(args["program"].as_str().unwrap_or(""));
    let argv = args["args"]
        .as_array()
        .ok_or_else(|| Error::InvalidArguments("args must be array".into()))?;
    command
        .args(argv.iter().filter_map(Value::as_str))
        .current_dir(&ctx.workspace)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    #[cfg(unix)]
    command.process_group(0);
    let accounting = AccountingClient::new(
        ctx.capabilities.resources.object.clone(),
        ctx.caller.clone(),
    )?;
    let mut child = command.spawn()?;
    let pid = child.id().expect("刚启动的进程拥有PID");
    let registered = accounting
        .child(pid)
        .await
        .map_err(Error::from)
        .and_then(|result| result);
    if let Err(error) = registered {
        terminate_group(pid).await;
        let _ = child.kill().await;
        let _ = child.wait().await;
        return Err(error);
    }
    let stdout = child.stdout.take().expect("已请求stdout管道");
    let stderr = child.stderr.take().expect("已请求stderr管道");
    let out = tokio::task::spawn_local(capture(stdout, ctx.clone()));
    let err = tokio::task::spawn_local(capture(stderr, ctx.clone()));
    let waited = {
        let waiting = reap(&mut child, pid, &accounting);
        tokio::pin!(waiting);
        tokio::select! {
            biased;
            _ = ctx.cancel.cancelled() => {
                terminate_group(pid).await;
                waiting.await
            }
            status = &mut waiting => status,
        }
    };
    // 即使wait或记账失败也回收剩余子树并排空两个读取任务。
    if waited.is_err() {
        terminate_group(pid).await;
        let _ = child.kill().await;
        let _ = child.wait().await;
    }
    let mut drain = Box::pin(async move {
        let stdout = out.await.map_err(|error| Error::Io(error.to_string()));
        let stderr = err.await.map_err(|error| Error::Io(error.to_string()));
        Ok::<_, Error>((stdout??, stderr??))
    });
    let captured = tokio::select! {
        biased;
        _ = ctx.cancel.cancelled() => {
            terminate_group(pid).await;
            drain.await
        }
        output = &mut drain => output,
    };
    ctx.cancelled()?;
    let status = waited?;
    let ((stdout, out_truncated), (stderr, err_truncated)) = captured?;
    let truncated = out_truncated || err_truncated;
    if !status.success() {
        return Err(Error::CommandFailed {
            code: status.code(),
            stdout,
            stderr,
            truncated,
        });
    }
    Ok(json!({"exit_code": status.code(), "stdout": stdout,
        "stderr": stderr, "truncated": truncated}))
}
async fn capture(
    mut stream: impl tokio::io::AsyncRead + Unpin,
    ctx: ToolContext,
) -> Result<(String, bool)> {
    let mut result = Vec::new();
    let mut chunk = [0; 4096];
    let mut truncated = false;
    let mut progress_error = None;
    loop {
        let count = stream.read(&mut chunk).await?;
        if count == 0 {
            break;
        }
        // 反馈失败仍读完管道，避免子进程被满管道阻塞。
        if progress_error.is_none() {
            progress_error = ctx
                .progress(String::from_utf8_lossy(&chunk[..count]).into_owned())
                .await
                .err();
        }
        let remain = 262144usize.saturating_sub(result.len());
        result.extend_from_slice(&chunk[..count.min(remain)]);
        truncated |= count > remain;
    }
    if let Some(error) = progress_error {
        return Err(error);
    }
    Ok((String::from_utf8_lossy(&result).into_owned(), truncated))
}
async fn reap(
    child: &mut tokio::process::Child,
    pid: u32,
    accounting: &AccountingClient,
) -> Result<std::process::ExitStatus> {
    let cpu = super::sampling::terminal_cpu(pid).await;
    let status = child.wait().await;
    let recorded = accounting.finish(pid, cpu).await;
    let status = status?;
    recorded??;
    Ok(status)
}
pub(super) async fn terminate_group(pid: u32) {
    #[cfg(unix)]
    {
        let _ = nix::sys::signal::killpg(
            nix::unistd::Pid::from_raw(pid as i32),
            nix::sys::signal::Signal::SIGKILL,
        );
    }
    #[cfg(windows)]
    {
        let _ = tokio::process::Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .output()
            .await;
    }
}
