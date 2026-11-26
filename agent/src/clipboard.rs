//! 显式剪贴板图片能力；终端bracketed paste始终只处理文字
use crate::{AttachmentStore, Error, ImageRef, Result};
use tokio::io::AsyncReadExt;
use tokio_util::sync::CancellationToken;

/// 平台后端选择，不根据粘贴文本猜测图片路径
#[derive(Clone, Copy, Debug)]
pub enum ClipboardBackend {
    /// Wayland MIME读取，依赖wl-paste
    Wayland,
    /// X11 selection读取，依赖xclip
    X11,
    /// macOS后端尚未实现，返回明确错误
    MacOs,
    /// Windows后端尚未实现，返回明确错误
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
        if std::env::var_os("WAYLAND_DISPLAY").is_some() && available("wl-paste") {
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
        let (program, query): (&str, &[&str]) = match self {
            Self::Wayland => ("wl-paste", &["--list-types"]),
            Self::X11 => ("xclip", &["-selection", "clipboard", "-t", "TARGETS", "-o"]),
            Self::MacOs => return Err(unavailable("macOS图片后端尚未实现")),
            Self::Windows => return Err(unavailable("Windows图片后端尚未实现")),
        };
        let types = read_command(program, query, cancel.clone()).await?;
        let types = std::str::from_utf8(&types).map_err(|_| unavailable("剪贴板MIME列表无效"))?;
        let mime = ["image/png", "image/jpeg", "image/webp"]
            .into_iter()
            .find(|mime| types.lines().any(|line| line.trim() == *mime))
            .ok_or_else(|| unavailable("剪贴板中没有支持的静态图片"))?;
        let args = match self {
            Self::Wayland => vec!["--no-newline", "--type", mime],
            _ => vec!["-selection", "clipboard", "-t", mime, "-o"],
        };
        let bytes = read_command(program, &args, cancel.clone()).await?;
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        // 解码不阻塞LocalSet；返回前等待有界CPU工作完成
        let image = tokio::task::spawn_blocking(move || store.import(&bytes, "clipboard".into()))
            .await
            .map_err(|_| unavailable("剪贴板图片导入任务失败"))??;
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        Ok(image)
    }
}
async fn read_command(program: &str, args: &[&str], cancel: CancellationToken) -> Result<Vec<u8>> {
    let mut child = tokio::process::Command::new(program)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| unavailable("剪贴板后端未安装或无法启动"))?;
    let stdout = child.stdout.take().unwrap();
    let read = async {
        let mut bytes = Vec::new();
        stdout
            .take((crate::attachments::MAX_IMAGE_BYTES + 1) as u64)
            .read_to_end(&mut bytes)
            .await?;
        Ok::<_, std::io::Error>(bytes)
    };
    let bytes = tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(Error::Cancelled),
        result = tokio::time::timeout(std::time::Duration::from_secs(5), read) => {
            match result {
                Ok(Ok(bytes)) if bytes.len() <= crate::attachments::MAX_IMAGE_BYTES => Ok(bytes),
                _ => Err(unavailable("剪贴板读取超时、失败或超过8MiB")),
            }
        }
    };
    if bytes.is_err() {
        let _ = child.kill().await;
    }
    let status = tokio::select! {
        biased;
        _ = cancel.cancelled() => {
            let _ = child.kill().await;
            child.wait().await?;
            return Err(Error::Cancelled);
        },
        result = tokio::time::timeout(std::time::Duration::from_secs(1), child.wait()) => result,
    };
    if !status.is_ok_and(|s| s.is_ok_and(|s| s.success())) {
        let _ = child.kill().await;
        let _ = child.wait().await;
        return Err(unavailable("剪贴板中没有PNG图片或后端读取失败"));
    }
    bytes
}
fn available(program: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|path| {
        std::env::split_paths(&path).any(|directory| directory.join(program).is_file())
    })
}
fn unavailable(message: &str) -> Error {
    Error::InvalidArguments(message.into())
}
