use crate::{Error, Result};
use std::path::{Component, Path, PathBuf};

/// Canonical workspace capability. All file tools resolve through this boundary.
pub fn workspace_root(path: &Path) -> Result<PathBuf> {
    let root = path.canonicalize()?;
    if !root.is_dir() {
        return Err(Error::Configuration("workspace must be directory".into()));
    }
    Ok(root)
}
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
/// Create an isolated VCS worktree. Existing working files are never reset.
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
