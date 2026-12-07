//! Business-scoped VCS clients; portable contracts belong to tools-provider.
mod client;
pub mod control;
mod services;

pub use client::{Client, create_worktree};
pub(crate) use magumu_tools_provider::vcs::{
    DIRECTORY, Directory, DirectoryClient, Failure, RepositoryClient, Status,
    WRITABLE_DIRECTORY, Workspace, WritableDirectory, WritableDirectoryClient,
    WritableRepositoryClient,
};
pub use services::install;
use tokio_util::sync::CancellationToken;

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
