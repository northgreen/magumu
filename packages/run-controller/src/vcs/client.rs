//! 可信宿主客户端；所有读取和写入均在同一 Application 的短 Scope 内执行。
use super::*;
use crate::Application;
use std::path::Path;

/// 可信宿主入口。这个本地包装器只负责调用作用域，从未跨 ABI 传递。
#[derive(Clone)]
pub struct Client {
    application: Application,
}
impl Client {
    /// 使用工作区写锁回收干净隔离目录，所有权与脏检查由提供者完成。
    pub async fn retire(
        &self,
        root: &Path,
        workspace: Workspace,
        cancel: &CancellationToken,
    ) -> crate::Result<()> {
        crate::components::workspace::retire(
            &self.application,
            root.to_owned(),
            workspace,
            cancel,
        )
        .await
    }
    /// 复用已装配的应用；调用时显式解析受管目录能力。
    pub fn new(application: Application) -> Self {
        Self { application }
    }
    /// 查询目录所属仓库；无仓库为 None，空库的 commit 为 None。
    pub async fn status(&self, path: &Path) -> crate::Result<Option<Status>> {
        let scope = self
            .application
            .scope("vcs.status", vec![DIRECTORY.into()])
            .await
            .map_err(bridge)?;
        let result = async {
            let directory = DirectoryClient::new(
                scope.require(DIRECTORY).await.map_err(bridge)?,
                scope.context(),
            )
            .map_err(bridge)?;
            let repository = directory
                .open(path.to_owned().into())
                .await
                .map_err(bridge)?
                .map_err(agent_error)?;
            let Some(repository) = repository else {
                return Ok(None);
            };
            let client =
                RepositoryClient::new(repository.object, scope.context())
                    .map_err(bridge)?;
            client
                .status()
                .await
                .map_err(bridge)?
                .map(Some)
                .map_err(agent_error)
        }
        .await;
        let cleanup = scope.close().await.map_err(bridge);
        result.and_then(|value| cleanup.map(|_| value))
    }
    /// 列举本提供者持久登记的隔离工作区；重启后仍可读取。
    pub async fn list(&self, path: &Path) -> crate::Result<Vec<Workspace>> {
        let scope = self
            .application
            .scope("vcs.list", vec![DIRECTORY.into()])
            .await
            .map_err(bridge)?;
        let result = async {
            let directory = DirectoryClient::new(
                scope.require(DIRECTORY).await.map_err(bridge)?,
                scope.context(),
            )
            .map_err(bridge)?;
            let repository = directory
                .open(path.to_owned().into())
                .await
                .map_err(bridge)?
                .map_err(agent_error)?
                .ok_or_else(|| agent_error(Failure::NotRepository))?;
            RepositoryClient::new(repository.object, scope.context())
                .map_err(bridge)?
                .list()
                .await
                .map_err(bridge)?
                .map_err(agent_error)
        }
        .await;
        let cleanup = scope.close().await.map_err(bridge);
        result.and_then(|value| cleanup.map(|_| value))
    }
    /// 创建工作区；取消观察先唤醒再排空 Scope。
    pub async fn create(
        &self,
        root: &Path,
        destination: &Path,
        cancel: &CancellationToken,
    ) -> crate::Result<Workspace> {
        crate::components::workspace::create_with_cancel(
            &self.application,
            root.to_owned(),
            destination.to_owned(),
            cancel,
        )
        .await
    }
}

/// 在显式应用内创建隔离工作区；通过公开 VCS 接口调用，Git/JJ 由 provider 执行。
pub async fn create_worktree(
    application: &Application,
    root: &Path,
    destination: &Path,
) -> crate::Result<()> {
    crate::components::workspace::install(application).await?;
    crate::components::workspace::create(
        application,
        root.to_owned(),
        destination.to_owned(),
    )
    .await
}
