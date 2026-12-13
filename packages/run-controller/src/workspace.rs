//! 规范路径与 VCS 工作区边界；合作式进程内校验不抵御恶意并发文件系统替换
use crate::{Error, Result};
use std::path::{Path, PathBuf};

use magumu_session_api::{
    WorkspaceDiagnostic, WorkspaceFailure, WorkspaceOperation,
};
use magumu_tools_provider::workspace::FileFailure;

pub(crate) fn file_error(path: &Path, reason: FileFailure) -> Error {
    Error::FileAccess {
        path: path.to_string_lossy().into_owned(),
        reason,
    }
}

fn path_io(path: &Path, error: std::io::Error) -> Error {
    match error.kind() {
        std::io::ErrorKind::NotFound => file_error(path, FileFailure::Missing),
        std::io::ErrorKind::PermissionDenied => {
            file_error(path, FileFailure::Permission)
        }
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
pub(crate) fn agent_workspace_root(path: &Path) -> Result<PathBuf> {
    use std::io::ErrorKind;
    let diagnostic = |reason| {
        Error::WorkspaceUnavailable(WorkspaceDiagnostic {
            path: path.display().to_string(),
            reason,
            operation: WorkspaceOperation::OpenWorkspace,
        })
    };
    let io = |error: std::io::Error| {
        diagnostic(match error.kind() {
            ErrorKind::NotFound => WorkspaceFailure::Missing,
            ErrorKind::NotADirectory => WorkspaceFailure::NotDirectory,
            ErrorKind::PermissionDenied => WorkspaceFailure::PermissionDenied,
            _ => WorkspaceFailure::Io,
        })
    };
    let root = path.canonicalize().map_err(io)?;
    if !root.metadata().map_err(io)?.is_dir() {
        return Err(diagnostic(WorkspaceFailure::NotDirectory));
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
        || path.components().any(|part| {
            matches!(part, std::path::Component::Prefix(_))
                && !path.is_absolute()
        })
    {
        return Err(file_error(path, FileFailure::InvalidPath));
    }
    let joined = root.join(path);
    let resolved = match joined.canonicalize() {
        Ok(path) => path,
        Err(error)
            if create && error.kind() == std::io::ErrorKind::NotFound =>
        {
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
