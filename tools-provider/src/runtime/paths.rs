//! 规范路径和应用级互斥；合作式校验保持原系统边界。
use crate::{
    Error, FileFailure, Result,
    workspace::{Workspace, WorkspaceLease},
};
use composition_compat::{path::PathValue, portable::ServiceRef};
use std::sync::Arc;
use std::{
    cell::RefCell,
    collections::BTreeMap,
    path::{Path, PathBuf},
    rc::Rc,
};
use tokio::sync::Mutex;

/// app创建唯一实例；同一规范根的所有绑定共用一个锁。
#[derive(Clone, Default)]
pub struct WorkspaceProvider {
    locks: Rc<RefCell<BTreeMap<PathBuf, Arc<Mutex<()>>>>>,
}
impl WorkspaceProvider {
    /// 绑定宿主授权根；实际解析和锁等待均发生在受管调用内。
    pub fn bind(&self, root: PathBuf) -> Workspace {
        let resolve_root = root.clone();
        let query_root = root.clone();
        let locks = self.locks.clone();
        Workspace {
            root: Rc::new(move |_, ()| {
                let root = query_root.clone();
                Box::pin(
                    async move { Ok(workspace_root(&root).map(Into::into)) },
                )
            }),
            resolve: Rc::new(move |_, (path, create)| {
                let root = resolve_root.clone();
                Box::pin(async move {
                    Ok(workspace_root(&root)
                        .and_then(|root| resolve(&root, &path, create))
                        .map(PathValue::from))
                })
            }),
            acquire: Rc::new(move |ctx, control| {
                let locks = locks.clone();
                let root = root.clone();
                Box::pin(async move {
                    let root = match workspace_root(&root) {
                        Ok(root) => root,
                        Err(error) => return Ok(Err(error)),
                    };
                    let lock =
                        locks.borrow_mut().entry(root).or_default().clone();
                    let cancel = control.subscribe(&ctx).await?;
                    let waiting = cancel.wait();
                    tokio::pin!(waiting);
                    let guard = tokio::select! {
                        biased;
                        cancelled = &mut waiting => {
                            let released = cancel.release().await;
                            cancelled?;
                            released?;
                            return Ok(Err(Error::Cancelled));
                        }
                        guard = lock.lock_owned() => guard,
                    };
                    cancel.release().await?;
                    waiting.await?;
                    let guard = RefCell::new(Some(guard));
                    let lease = WorkspaceLease(Rc::new(move || {
                        guard.borrow_mut().take();
                        Ok(())
                    }));
                    Ok(Ok(ServiceRef::new(ctx.publish(Rc::new(lease))?)?))
                })
            }),
        }
    }
}

pub(super) fn file_error(path: &Path, reason: FileFailure) -> Error {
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
pub(super) fn workspace_root(path: &Path) -> Result<PathBuf> {
    let root = path.canonicalize()?;
    if !root.is_dir() {
        return Err(Error::Configuration("workspace must be directory".into()));
    }
    Ok(root)
}
pub(super) fn resolve(
    root: &Path,
    relative: &str,
    create: bool,
) -> Result<PathBuf> {
    let path = Path::new(relative);
    if relative.is_empty() || relative.contains('\0') {
        return Err(file_error(path, FileFailure::InvalidPath));
    }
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
            // 悬空链接保留为已存在对象。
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
