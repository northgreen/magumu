//! 写操作串行化和失败收尾；持久账本是回收授权的唯一来源。
use super::*;
use std::{
    collections::BTreeSet,
    ffi::OsString,
    sync::atomic::{AtomicU64, Ordering},
};
static NEXT_WORKSPACE: AtomicU64 = AtomicU64::new(1);

impl ProcessRepository {
    pub(super) async fn create_workspace(
        &self,
        destination: PathBuf,
        cancel: CancellationToken,
    ) -> Result<Workspace> {
        let _guard = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(Failure::Cancelled),
            guard = self.lock.lock() => guard,
        };
        let _file_lock = self.registry.lock()?;
        let destination = destination_path(&destination)?;
        let name = format!(
            "magumu-{}-{}-{}",
            std::process::id(),
            crate::now_ms(),
            NEXT_WORKSPACE.fetch_add(1, Ordering::Relaxed)
        );
        let workspace = Workspace {
            name,
            path: destination.clone().into(),
        };
        // 先持久化创建意图，进程中断后仍可按原所有权检查/回收。
        self.registry.insert(&workspace)?;
        if let Err(error) = std::fs::create_dir(&destination) {
            self.registry.remove(&workspace)?;
            if error.kind() == std::io::ErrorKind::AlreadyExists {
                return Err(Failure::DestinationExists);
            }
            return Err(command::io(error));
        }
        let directory = identity::file_identity(&destination)
            .map_err(|_| Failure::CleanupRequired(workspace.path.clone()))?;
        self.registry
            .bind(&workspace, registry::State::Reserved(directory.clone()))
            .map_err(|_| Failure::CleanupRequired(workspace.path.clone()))?;
        let result = self.run_create(&workspace, &destination, &cancel).await;
        // 子进程已 wait。目录预留身份与真实 admin 同时可证明时才签发授权。
        // 失败确认也可能发生在后端创建完成之后，仍须保留原取消收尾保证。
        if let Ok(identity) = self.capture_identity(&workspace).await {
            if identity.directory != directory {
                return Err(Failure::CleanupRequired(workspace.path.clone()));
            }
            self.registry
                .bind(&workspace, registry::State::Ready(identity))
                .map_err(|_| Failure::CleanupRequired(workspace.path.clone()))?;
        } else if result.is_ok() {
            return Err(Failure::CleanupRequired(workspace.path.clone()));
        }
        if result.is_ok() && !cancel.is_cancelled() {
            return Ok(workspace);
        }
        // 禁止因取消丢弃创建 future；子进程已 wait 后，独立取消域执行安全回滚。
        if self.remove_created(&workspace).await.is_err() {
            return Err(Failure::CleanupRequired(destination.into()));
        }
        self.registry.remove(&workspace)?;
        result?;
        Err(Failure::Cancelled)
    }

    async fn run_create(
        &self,
        workspace: &Workspace,
        destination: &Path,
        cancel: &CancellationToken,
    ) -> Result<Vec<u8>> {
        if self.kind == Kind::Git {
            let args = create_args(self.kind, destination, &workspace.name);
            return run(&self.root, self.kind, args, cancel).await;
        }
        // JJ 的 argv 解析仅接受 UTF-8。通过原生 cwd 传递目标，argv 保持 "."。
        let mut args = vec![
            OsString::from("--repository"),
            self.root.as_os_str().to_owned(),
        ];
        args.extend(create_args(self.kind, Path::new("."), &workspace.name));
        run(destination, self.kind, args, cancel).await
    }

    pub(super) async fn commit_changes(
        &self,
        message: String,
        cancel: CancellationToken,
    ) -> Result<Status> {
        if message.trim().is_empty() || message.len() > 65536 || message.contains('\0') {
            return Err(Failure::InvalidOutput);
        }
        let _guard = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(Failure::Cancelled),
            guard = self.lock.lock() => guard,
        };
        let _file_lock = self.registry.lock()?;
        if self.kind == Kind::Git {
            run(&self.root, self.kind, ["add", "--all", "--", "."], &cancel).await?;
        }
        run(&self.root, self.kind, ["commit", "-m", &message], &cancel).await?;
        self.read_status(&cancel).await
    }

    pub(super) async fn retire_workspace(
        &self,
        workspace: Workspace,
        cancel: CancellationToken,
    ) -> Result<()> {
        let _guard = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(Failure::Cancelled),
            guard = self.lock.lock() => guard,
        };
        let _file_lock = self.registry.lock()?;
        if !self.registry.list()?.contains(&workspace) {
            return Err(Failure::NotManaged);
        }
        if cancel.is_cancelled() {
            return Err(Failure::Cancelled);
        }
        // 已准入回收完整等待，避免 forget 和目录删除之间被取消切断。
        self.remove_created(&workspace).await?;
        self.registry.remove(&workspace)
    }

    async fn remove_created(&self, workspace: &Workspace) -> Result<()> {
        let path: PathBuf = workspace
            .path
            .clone()
            .try_into()
            .map_err(|_| Failure::InvalidPath)?;
        if !path.try_exists().map_err(command::io)? {
            return Ok(());
        }
        let canonical = path.canonicalize().map_err(|_| Failure::NotManaged)?;
        if canonical != path || canonical == self.root {
            return Err(Failure::NotManaged);
        }
        let expected = match self.registry.state(workspace)? {
            registry::State::Intent => {
                return Err(Failure::CleanupRequired(workspace.path.clone()));
            }
            registry::State::Reserved(directory) => {
                return remove_reserved(&path, workspace, directory);
            }
            registry::State::Ready(identity) => identity,
        };
        let actual = self
            .capture_identity(workspace)
            .await
            .map_err(|_| Failure::NotManaged)?;
        if actual != expected {
            return Err(Failure::NotManaged);
        }
        let cancel = CancellationToken::new();
        if self.kind == Kind::Git {
            let output = run(
                &path,
                self.kind,
                [
                    "status",
                    "--porcelain=v1",
                    "-z",
                    "--untracked-files=all",
                    "--ignored=matching",
                ],
                &cancel,
            )
            .await?;
            if !output.is_empty() {
                return Err(Failure::Dirty);
            }
            if self
                .capture_identity(workspace)
                .await
                .map_err(|_| Failure::NotManaged)?
                != expected
            {
                return Err(Failure::NotManaged);
            }
            let args = vec![
                OsString::from("worktree"),
                "remove".into(),
                "--".into(),
                path.into_os_string(),
            ];
            run(&self.root, self.kind, args, &cancel).await?;
            return Ok(());
        }
        ensure_jj_clean(&path).await?;
        if self
            .capture_identity(workspace)
            .await
            .map_err(|_| Failure::NotManaged)?
            != expected
        {
            return Err(Failure::NotManaged);
        }
        let names = run(
            &self.root,
            self.kind,
            ["workspace", "list", "-T", "name ++ \"\\0\""],
            &cancel,
        )
        .await?;
        if !text(&names)?.split('\0').any(|name| name == workspace.name) {
            return Err(Failure::NotManaged);
        }
        run(
            &self.root,
            self.kind,
            ["workspace", "forget", "--", &workspace.name],
            &cancel,
        )
        .await?;
        expected.verify_filesystem(&path)?;
        std::fs::remove_dir_all(&path).map_err(command::io)
    }
}

fn remove_reserved(
    path: &Path,
    workspace: &Workspace,
    directory: identity::FileIdentity,
) -> Result<()> {
    if identity::file_identity(path).map_err(|_| Failure::NotManaged)? != directory {
        return Err(Failure::NotManaged);
    }
    if std::fs::read_dir(path)
        .map_err(command::io)?
        .next()
        .is_some()
    {
        return Err(Failure::CleanupRequired(workspace.path.clone()));
    }
    std::fs::remove_dir(path).map_err(command::io)
}

fn destination_path(path: &Path) -> Result<PathBuf> {
    // symlink_metadata 同样识别悬空链接，绝不把它视作空闲路径。
    match std::fs::symlink_metadata(path) {
        Ok(_) => return Err(Failure::DestinationExists),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(command::io(error)),
    }
    let parent = path
        .parent()
        .ok_or(Failure::InvalidPath)?
        .canonicalize()
        .map_err(command::io)?;
    let name = path.file_name().ok_or(Failure::InvalidPath)?;
    Ok(parent.join(name))
}
fn create_args(kind: Kind, path: &Path, name: &str) -> Vec<OsString> {
    let mut args: Vec<OsString> = match kind {
        Kind::Git => vec!["worktree".into(), "add".into(), "--detach".into()],
        Kind::Jujutsu => vec![
            "workspace".into(),
            "add".into(),
            "--no-colocate".into(),
            "--name".into(),
            name.into(),
        ],
    };
    args.push("--".into());
    args.push(path.as_os_str().to_owned());
    args
}
async fn ensure_jj_clean(path: &Path) -> Result<()> {
    let cancel = CancellationToken::new();
    let diff = run(path, Kind::Jujutsu, ["diff", "--summary"], &cancel).await?;
    if !diff.is_empty() {
        return Err(Failure::Dirty);
    }
    let files = run(
        path,
        Kind::Jujutsu,
        ["file", "list", "-T", "path ++ \"\\0\""],
        &cancel,
    )
    .await?;
    let tracked: BTreeSet<PathBuf> = files
        .split(|byte| *byte == 0)
        .filter(|name| !name.is_empty())
        .map(identity::raw_path)
        .collect::<Result<_>>()?;
    ensure_no_untracked(path, &tracked)
}
fn ensure_no_untracked(root: &Path, tracked: &BTreeSet<PathBuf>) -> Result<()> {
    let mut pending = vec![root.to_owned()];
    let mut count = 0;
    while let Some(directory) = pending.pop() {
        for entry in std::fs::read_dir(directory).map_err(command::io)? {
            let entry = entry.map_err(command::io)?;
            let path = entry.path();
            if path == root.join(".jj") {
                continue;
            }
            count += 1;
            if count > 100_000 {
                return Err(Failure::Dirty);
            }
            let relative = path.strip_prefix(root).map_err(|_| Failure::InvalidPath)?;
            let kind = entry.file_type().map_err(command::io)?;
            if kind.is_dir() {
                if !tracked.iter().any(|file| file.starts_with(relative)) {
                    return Err(Failure::Dirty);
                }
                pending.push(path);
            } else if !tracked.contains(relative) {
                return Err(Failure::Dirty);
            }
        }
    }
    Ok(())
}
