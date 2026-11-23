//! 规范路径与 VCS 工作区边界；合作式进程内校验不抵御恶意并发文件系统替换
use crate::{Error, Result};
use std::path::{Component, Path, PathBuf};

/// 规范化 path 为已有工作区目录；非目录为 Configuration，系统失败为 Io
pub fn workspace_root(path: &Path) -> Result<PathBuf> {
    let root = path.canonicalize()?;
    if !root.is_dir() {
        return Err(Error::Configuration("workspace must be directory".into()));
    }
    Ok(root)
}
/// 在已规范化 root 内解析 relative；create 允许目标不存在但父目录必须存在
///
/// 绝对路径、上级跳转和符号链接逃逸为 PermissionDenied；缺失读取目标为 Io
pub fn resolve(root: &Path, relative: &str, create: bool) -> Result<PathBuf> {
    let path = Path::new(relative);
    if path.is_absolute()
        || path.components().any(|c| {
            matches!(
                c,
                Component::ParentDir | Component::Prefix(_) | Component::RootDir
            )
        })
    {
        return Err(Error::PermissionDenied("path escapes workspace".into()));
    }
    let joined = root.join(path);
    let resolved = if joined.exists() {
        joined.canonicalize()?
    } else if create {
        let parent = joined
            .parent()
            .ok_or_else(|| Error::PermissionDenied("missing parent".into()))?
            .canonicalize()?;
        parent.join(
            joined
                .file_name()
                .ok_or_else(|| Error::PermissionDenied("missing filename".into()))?,
        )
    } else {
        return Err(Error::Io(format!("path does not exist: {relative}")));
    };
    if !resolved.starts_with(root) {
        return Err(Error::PermissionDenied("symlink escapes workspace".into()));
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
