//! 规范路径与 VCS 工作区边界；合作式进程内校验不抵御恶意并发文件系统替换
use crate::{Error, Result};
use std::path::{Path, PathBuf};

/// 受管文件访问的稳定错误分类。
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub enum FileFailure {
    /// 空路径、NUL 或当前平台无法解释的路径前缀。
    InvalidPath,
    /// 规范化结果超出授权工作区。
    OutsideWorkspace,
    /// 目标或父目录缺失。
    Missing,
    /// 操作系统拒绝访问。
    Permission,
    /// 文本读取目标为目录、FIFO、设备等特殊文件。
    NotRegular,
}

pub(crate) fn file_error(path: &Path, reason: FileFailure) -> Error {
    Error::FileAccess {
        path: path.to_string_lossy().into_owned(),
        reason,
    }
}

fn path_io(path: &Path, error: std::io::Error) -> Error {
    match error.kind() {
        std::io::ErrorKind::NotFound => file_error(path, FileFailure::Missing),
        std::io::ErrorKind::PermissionDenied => file_error(path, FileFailure::Permission),
        _ => error.into(),
    }
}

/// 规范化 path 为已有工作区目录；非目录为 Configuration，系统失败为 Io
pub fn workspace_root(path: &Path) -> Result<PathBuf> {
    let root = path.canonicalize()?;
    if !root.is_dir() {
        return Err(Error::Configuration("workspace must be directory".into()));
    }
    Ok(root)
}
/// 在已规范化 root 内解析路径；绝对路径与相对路径使用同一授权根。
/// create 仅允许最后一段缺失，符号链接按操作系统语义解析后检查边界。
pub fn resolve(root: &Path, relative: &str, create: bool) -> Result<PathBuf> {
    let path = Path::new(relative);
    if relative.is_empty() || relative.contains('\0') {
        return Err(file_error(path, FileFailure::InvalidPath));
    }
    // Unix 的反斜线是普通字符，拒绝伪装成盘符或 UNC 的跨平台输入。
    #[cfg(not(windows))]
    if relative.starts_with('\\')
        || relative.as_bytes().get(1) == Some(&b':')
        || relative.contains('\\')
    {
        return Err(file_error(path, FileFailure::InvalidPath));
    }
    #[cfg(windows)]
    if (path.has_root() && !path.is_absolute())
        || path
            .components()
            .any(|part| matches!(part, std::path::Component::Prefix(_)) && !path.is_absolute())
    {
        return Err(file_error(path, FileFailure::InvalidPath));
    }
    let joined = root.join(path);
    let resolved = match joined.canonicalize() {
        Ok(path) => path,
        Err(error) if create && error.kind() == std::io::ErrorKind::NotFound => {
            // 悬空链接仍是已存在的对象，禁止将其误作可创建目标。
            if std::fs::symlink_metadata(&joined).is_ok() {
                return Err(path_io(&joined, error));
            }
            let parent = joined
                .parent()
                .ok_or_else(|| file_error(path, FileFailure::InvalidPath))?;
            let parent = parent
                .canonicalize()
                .map_err(|error| path_io(parent, error))?;
            let name = joined
                .file_name()
                .ok_or_else(|| file_error(path, FileFailure::InvalidPath))?;
            parent.join(name)
        }
        Err(error) => return Err(path_io(&joined, error)),
    };
    if !resolved.starts_with(root) {
        return Err(file_error(path, FileFailure::OutsideWorkspace));
    }
    Ok(resolved)
}
/// 在 destination 创建隔离 VCS 工作区，优先检测 JJ，否则调用 Git
///
/// 不重置现有文件；已存在目标为 Configuration，子进程失败为 Io
/// 不隐式授予模型执行权限，可信宿主须在调用边缘授权
pub async fn create_worktree(root: &Path, destination: &Path) -> Result<()> {
    if destination.exists() {
        return Err(Error::Configuration("worktree destination exists".into()));
    }
    let is_jj = tokio::process::Command::new("jj")
        .arg("root")
        .current_dir(root)
        .output()
        .await
        .is_ok_and(|o| o.status.success());
    let mut command = tokio::process::Command::new(if is_jj { "jj" } else { "git" });
    command.current_dir(root);
    if is_jj {
        command.args(["workspace", "add"]).arg(destination);
    } else {
        command
            .args(["worktree", "add", "--detach"])
            .arg(destination);
    }
    let output = command.output().await?;
    if !output.status.success() {
        return Err(Error::Io(
            String::from_utf8_lossy(&output.stderr).into_owned(),
        ));
    }
    Ok(())
}
