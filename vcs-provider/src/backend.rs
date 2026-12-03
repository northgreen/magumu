use futures_util::future::LocalBoxFuture;
use magumu_tools_provider::vcs::{Result, Status, Workspace};
use std::{path::PathBuf, rc::Rc};
use tokio_util::sync::CancellationToken;

pub trait Backend {
    fn open(
        &self,
        path: PathBuf,
    ) -> LocalBoxFuture<'_, Result<Option<Rc<dyn RepositoryBackend>>>>;
}

pub trait RepositoryBackend {
    fn status(&self) -> LocalBoxFuture<'_, Result<Status>> {
        self.status_with_cancel(CancellationToken::new())
    }
    fn status_with_cancel(
        &self,
        cancel: CancellationToken,
    ) -> LocalBoxFuture<'_, Result<Status>>;
    fn list(&self) -> LocalBoxFuture<'_, Result<Vec<Workspace>>>;
    fn create(
        &self,
        destination: PathBuf,
        cancel: CancellationToken,
    ) -> LocalBoxFuture<'_, Result<Workspace>>;
    fn commit(
        &self,
        message: String,
        cancel: CancellationToken,
    ) -> LocalBoxFuture<'_, Result<Status>>;
    fn retire(
        &self,
        workspace: Workspace,
        cancel: CancellationToken,
    ) -> LocalBoxFuture<'_, Result<()>>;
}
