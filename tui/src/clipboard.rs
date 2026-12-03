//! 显式剪贴板图片能力；终端bracketed paste始终只处理文字
use magumu_orchestration::{AttachmentStore, Error, ImageRef, Result};
mod platform;
use tokio::io::AsyncReadExt;
use tokio_util::sync::CancellationToken;

/// 平台后端选择，不根据粘贴文本猜测图片路径
#[derive(Clone, Copy, Debug)]
pub enum ClipboardBackend {
    /// Wayland MIME读取，依赖wl-paste
    Wayland,
    /// X11 selection读取，依赖xclip
    X11,
    /// macOS AppKit图片后端，依赖Swift工具；未实机验证
    MacOs,
    /// Windows STA/Forms图片后端，依赖Windows PowerShell；未实机验证
    Windows,
}
impl ClipboardBackend {
    /// Linux优先Wayland；无显示服务明确失败
    pub fn detect() -> Result<Self> {
        if cfg!(target_os = "macos") {
            return Ok(Self::MacOs);
        }
        if cfg!(windows) {
            return Ok(Self::Windows);
        }
        if std::env::var_os("WAYLAND_DISPLAY").is_some()
            && available("wl-paste")
        {
            return Ok(Self::Wayland);
        }
        if std::env::var_os("DISPLAY").is_some() && available("xclip") {
            return Ok(Self::X11);
        }
        Err(unavailable("没有可用剪贴板显示服务"))
    }
    /// 显式用户动作读取；至多8MiB，五秒超时，取消终止并回收后端子进程
    pub async fn paste(
        self,
        store: AttachmentStore,
        cancel: CancellationToken,
    ) -> Result<ImageRef> {
        let bytes = match self {
            Self::Wayland => {
                linux_image("wl-paste", true, cancel.clone()).await?
            }
            Self::X11 => linux_image("xclip", false, cancel.clone()).await?,
            Self::MacOs => {
                read_command(
                    "/usr/bin/swift",
                    &["-e", platform::MACOS],
                    cancel.clone(),
                )
                .await?
            }
            Self::Windows => {
                read_command(
                    "powershell.exe",
                    &[
                        "-NoProfile",
                        "-NonInteractive",
                        "-STA",
                        "-Command",
                        platform::WINDOWS,
                    ],
                    cancel.clone(),
                )
                .await?
            }
        };
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        // 解码不阻塞LocalSet；返回前等待有界CPU工作完成
        let image = tokio::task::spawn_blocking(move || {
            store.import(&bytes, "clipboard".into())
        })
        .await
        .map_err(|_| unavailable("剪贴板图片导入任务失败"))??;
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        Ok(image)
    }
}
async fn linux_image(
    program: &str,
    wayland: bool,
    cancel: CancellationToken,
) -> Result<Vec<u8>> {
    let query = if wayland {
        vec!["--list-types"]
    } else {
        vec!["-selection", "clipboard", "-t", "TARGETS", "-o"]
    };
    let types = read_command(program, &query, cancel.clone()).await?;
    let types = std::str::from_utf8(&types)
        .map_err(|_| unavailable("剪贴板MIME列表无效"))?;
    let mime = ["image/png", "image/jpeg", "image/webp"]
        .into_iter()
        .find(|mime| types.lines().any(|line| line.trim() == *mime))
        .ok_or_else(|| unavailable("剪贴板中没有支持的静态图片"))?;
    let args = if wayland {
        vec!["--no-newline", "--type", mime]
    } else {
        vec!["-selection", "clipboard", "-t", mime, "-o"]
    };
    read_command(program, &args, cancel).await
}
async fn read_command(
    program: &str,
    args: &[&str],
    cancel: CancellationToken,
) -> Result<Vec<u8>> {
    let mut command = tokio::process::Command::new(program);
    command
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    #[cfg(unix)]
    command.process_group(0);
    let mut child = command
        .spawn()
        .map_err(|_| unavailable("剪贴板后端未安装或无法启动"))?;
    let bytes = read_stdout(child.stdout.take().unwrap(), &cancel).await;
    finish_backend(child, bytes, cancel).await
}
async fn read_stdout(
    stdout: tokio::process::ChildStdout,
    cancel: &CancellationToken,
) -> Result<Vec<u8>> {
    let read = async {
        let mut bytes = Vec::new();
        stdout
            .take(
                (magumu_orchestration::attachments::MAX_IMAGE_BYTES + 1) as u64,
            )
            .read_to_end(&mut bytes)
            .await?;
        Ok::<_, std::io::Error>(bytes)
    };
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(Error::Cancelled),
        result = tokio::time::timeout(std::time::Duration::from_secs(5), read) => {
            match result {
                Ok(Ok(bytes)) if bytes.len() <= magumu_orchestration::attachments::MAX_IMAGE_BYTES => Ok(bytes),
                _ => Err(unavailable("剪贴板读取超时、失败或超过8MiB")),
            }
        }
    }
}
async fn finish_backend(
    mut child: tokio::process::Child,
    bytes: Result<Vec<u8>>,
    cancel: CancellationToken,
) -> Result<Vec<u8>> {
    if bytes.is_err() {
        terminate(&mut child).await;
    }
    let status = tokio::select! {
        biased;
        _ = cancel.cancelled() => {
            terminate(&mut child).await;
            child.wait().await?;
            return Err(Error::Cancelled);
        },
        result = tokio::time::timeout(std::time::Duration::from_secs(1), child.wait()) => result,
    };
    if !status.is_ok_and(|s| s.is_ok_and(|s| s.success())) {
        terminate(&mut child).await;
        let _ = child.wait().await;
        return bytes
            .and_then(|_| Err(unavailable("剪贴板没有图片或后端读取失败")));
    }
    bytes
}
async fn terminate(child: &mut tokio::process::Child) {
    #[cfg(unix)]
    if let Some(pid) = child.id() {
        // 后端在独立进程组中启动；负 PID 终止整个组。
        unsafe {
            libc::kill(-(pid as i32), libc::SIGKILL);
        }
    }
    #[cfg(windows)]
    if let Some(pid) = child.id() {
        let _ = tokio::process::Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .await;
    }
    let _ = child.kill().await;
}
fn available(program: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|path| {
        std::env::split_paths(&path)
            .any(|directory| directory.join(program).is_file())
    })
}
fn unavailable(message: &str) -> Error {
    Error::InvalidArguments(message.into())
}
