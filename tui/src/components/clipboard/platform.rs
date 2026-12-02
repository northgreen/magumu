//! 平台程序只接收固定argv与UTF-8管道；失败和取消均回收直接子进程。
use super::{ClipboardError as Error, MAX_TEXT_BYTES};
use std::process::Stdio;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

type Result<T> = std::result::Result<T, Error>;

fn command(read: bool, x11: bool) -> Result<tokio::process::Command> {
    let (program, args): (&str, &[&str]) = if cfg!(target_os = "macos") {
        (if read { "pbpaste" } else { "pbcopy" }, &[])
    } else if cfg!(windows) {
        let script = if read {
            "[Console]::OutputEncoding=[Text.UTF8Encoding]::new(); Get-Clipboard -Raw | ForEach-Object { [Console]::Write($_) }"
        } else {
            "[Console]::InputEncoding=[Text.UTF8Encoding]::new(); Set-Clipboard -Value ([Console]::In.ReadToEnd())"
        };
        return Ok(powershell(script));
    } else if !x11 && std::env::var_os("WAYLAND_DISPLAY").is_some() {
        if read {
            (
                "wl-paste",
                &["--no-newline", "--type", "text/plain;charset=utf-8"],
            )
        } else {
            ("wl-copy", &["--type", "text/plain;charset=utf-8"])
        }
    } else if std::env::var_os("DISPLAY").is_some() {
        if read {
            (
                "xclip",
                &["-selection", "clipboard", "-out", "-target", "UTF8_STRING"],
            )
        } else {
            (
                "xclip",
                &["-selection", "clipboard", "-in", "-target", "UTF8_STRING"],
            )
        }
    } else {
        return Err(Error::Unavailable);
    };
    let mut command = tokio::process::Command::new(program);
    command.args(args);
    Ok(command)
}
fn powershell(script: &str) -> tokio::process::Command {
    let mut command = tokio::process::Command::new("powershell.exe");
    command.args(["-NoProfile", "-NonInteractive", "-STA", "-Command", script]);
    command
}
pub(super) async fn write(text: String) -> Result<()> {
    operate(false, Some(text)).await.map(|_| ())
}
pub(super) async fn read() -> Result<String> {
    String::from_utf8(operate(true, None).await?)
        .map_err(|_| Error::InvalidUtf8)
}
async fn operate(read: bool, text: Option<String>) -> Result<Vec<u8>> {
    let result =
        run_with_output(command(read, false)?, text.clone(), read).await;
    let fallback = cfg!(target_os = "linux")
        && std::env::var_os("WAYLAND_DISPLAY").is_some()
        && std::env::var_os("DISPLAY").is_some();
    if result.is_err() && fallback {
        return run_with_output(command(read, true)?, text, read).await;
    }
    result
}
async fn run_with_output(
    mut command: tokio::process::Command,
    text: Option<String>,
    capture: bool,
) -> Result<Vec<u8>> {
    command
        .stdin(Stdio::piped())
        // 写剪贴板的后台所有者可能继承stdout；它没有回复正文，不能等待EOF。
        .stdout(if capture {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let mut child = command.spawn().map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            Error::Unavailable
        } else {
            io_error(error)
        }
    })?;
    let stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take();
    let operation = async {
        // 双向管道必须同时推进；先写满stdin再读stdout会互相等待。
        let ((), bytes) =
            tokio::try_join!(write_input(stdin, text), read_output(stdout))?;
        let status = child.wait().await.map_err(io_error)?;
        if !status.success() {
            return Err(Error::BackendFailed(status.to_string()));
        }
        Ok(bytes)
    };
    let result =
        tokio::time::timeout(std::time::Duration::from_secs(2), operation)
            .await
            .unwrap_or(Err(Error::Timeout));
    if result.is_err() {
        let _ = child.kill().await;
        let _ = child.wait().await;
    }
    result
}

async fn write_input(
    mut stdin: tokio::process::ChildStdin,
    text: Option<String>,
) -> Result<()> {
    if let Some(text) = text {
        stdin.write_all(text.as_bytes()).await.map_err(io_error)?;
    }
    stdin.shutdown().await.map_err(io_error)
}

async fn read_output(
    stdout: Option<tokio::process::ChildStdout>,
) -> Result<Vec<u8>> {
    let Some(stdout) = stdout else {
        return Ok(vec![]);
    };
    let mut bytes = vec![];
    stdout
        .take(MAX_TEXT_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .await
        .map_err(io_error)?;
    if bytes.len() > MAX_TEXT_BYTES {
        return Err(Error::TooLarge);
    }
    Ok(bytes)
}
fn io_error(error: std::io::Error) -> Error {
    Error::BackendFailed(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn run(
        command: tokio::process::Command,
        text: Option<String>,
    ) -> Result<Vec<u8>> {
        run_with_output(command, text, true).await
    }
    #[tokio::test]
    async fn clipboard_drains_stdout_while_writing_large_stdin() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("large-clipboard");
        let text = "x".repeat(256 * 1024);
        let mut command = tokio::process::Command::new("tee");
        command.arg(&path);
        assert_eq!(
            run(command, Some(text.clone())).await.unwrap(),
            text.as_bytes()
        );
        assert_eq!(std::fs::read(path).unwrap(), text.as_bytes());
    }

    #[tokio::test]
    async fn write_backend_discards_output_and_read_budget_remains_enforced() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("write-only");
        let text = "原文😀".repeat(32768);
        let mut writer = tokio::process::Command::new("tee");
        writer.arg(&path);
        let output = run_with_output(writer, Some(text.clone()), false)
            .await
            .unwrap();
        assert!(output.is_empty());
        assert_eq!(std::fs::read(path).unwrap(), text.as_bytes());

        let mut excessive = tokio::process::Command::new("python3");
        excessive.args([
            "-c",
            "import sys; sys.stdout.buffer.write(b'x' * (1048576 + 1))",
        ]);
        assert_eq!(run(excessive, None).await, Err(Error::TooLarge));
    }

    #[tokio::test]
    async fn observes_exact_clipboard_bytes_and_bounded_failure() {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("clipboard");
        let text = "  中文\t👩‍💻e\u{301}\n第二行\n";
        let mut writer = tokio::process::Command::new("tee");
        writer.arg(&file);
        assert_eq!(
            run(writer, Some(text.into())).await.unwrap(),
            text.as_bytes()
        );
        assert_eq!(std::fs::read(&file).unwrap(), text.as_bytes());
        let mut reader = tokio::process::Command::new("dd");
        reader.arg(format!("if={}", file.display()));
        assert_eq!(run(reader, None).await.unwrap(), text.as_bytes());
        let mut failure = tokio::process::Command::new("sh");
        failure.args(["-c", "exit 19"]);
        assert!(matches!(
            run(failure, None).await,
            Err(Error::BackendFailed(_))
        ));
        let mut stall = tokio::process::Command::new("sleep");
        stall.arg("5");
        assert_eq!(run(stall, None).await, Err(Error::Timeout));
    }
}
