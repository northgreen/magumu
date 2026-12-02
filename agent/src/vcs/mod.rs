//! 类型化 VCS 能力。目录、只读仓库和写仓库分离授权；宿主状态从未跨 ABI。
mod client;
pub mod control;
mod services;
mod types;

pub use client::{Client, create_worktree};
use futures_util::future::LocalBoxFuture;
pub use services::publish_directories;
pub use services::{
    Directory, DirectoryClient, DirectoryInputs, Repository, RepositoryClient,
    WritableDirectory, WritableDirectoryClient, WritableDirectoryInputs,
    WritableRepository, WritableRepositoryClient, export_directory,
    export_writable_directory, install, install_backend,
};
use std::{path::PathBuf, rc::Rc};
use tokio_util::sync::CancellationToken;
pub use types::{Failure, Kind, Result, Status, Workspace};

/// 只读目录契约；授予此接口只允许发现和读取。
pub const DIRECTORY: &str = "vcs.directory/v1";
/// 写目录契约；须由可信宿主显式授予，普通读者无法取得。
pub const WRITABLE_DIRECTORY: &str = "vcs.writable_directory/v1";

/// 提供者内部的目录后端；跨 ABI 只导出生成的 Object。
pub trait Backend {
    /// 打开并限域至发现的仓库根；没有仓库返回 None，故障保留错误。
    fn open(
        &self,
        path: PathBuf,
    ) -> LocalBoxFuture<'_, Result<Option<Rc<dyn RepositoryBackend>>>>;
}

/// 单仓库后端的本地实现。进程、锁和 Rc 留在提供者内部。
pub trait RepositoryBackend {
    /// 查询当前 commit/change 与 dirty。
    fn status(&self) -> LocalBoxFuture<'_, Result<Status>> {
        self.status_with_cancel(CancellationToken::new())
    }
    /// 可取消查询；返回前必须回收实际子进程。
    fn status_with_cancel(
        &self,
        cancel: CancellationToken,
    ) -> LocalBoxFuture<'_, Result<Status>>;
    /// 列举此仓库登记的工作区。
    fn list(&self) -> LocalBoxFuture<'_, Result<Vec<Workspace>>>;
    /// 创建隔离工作区；取消必须回收子进程并检查部分创建。
    fn create(
        &self,
        destination: PathBuf,
        cancel: CancellationToken,
    ) -> LocalBoxFuture<'_, Result<Workspace>>;
    /// 提交当前工作区的修改；成功后返回新的身份。
    fn commit(
        &self,
        message: String,
        cancel: CancellationToken,
    ) -> LocalBoxFuture<'_, Result<Status>>;
    /// 仅回收此仓库登记的干净隔离工作区，保留主工作区与用户文件。
    fn retire(
        &self,
        workspace: Workspace,
        cancel: CancellationToken,
    ) -> LocalBoxFuture<'_, Result<()>>;
}

fn bridge(error: composition_compat::Error) -> crate::Error {
    crate::Error::Protocol(format!("VCS 组件调用失败：{error}"))
}

pub(crate) fn agent_error(error: Failure) -> crate::Error {
    match error {
        Failure::Cancelled => crate::Error::Cancelled,
        Failure::CleanupRequired(path) => crate::Error::PartialEffects(
            format!("VCS 创建收尾需检查：{path:?}"),
        ),
        error => crate::Error::Io(format!("VCS：{error:?}")),
    }
}
