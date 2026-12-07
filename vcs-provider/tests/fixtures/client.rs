use composition_compat::{ExportObject, portable::ServiceRef};
use composition_host::Application;
use magumu_tools_provider::vcs::*;
use std::{path::Path, rc::Rc};
use tokio_util::sync::CancellationToken;

pub struct Client(Application);
impl Client {
    pub fn new(application: Application) -> Self {
        Self(application)
    }
    async fn read(
        &self,
        path: &Path,
    ) -> Result<(composition_host::Scope, RepositoryClient)> {
        let scope = self
            .0
            .scope("vcs.fixture.read", vec![DIRECTORY.into()])
            .await
            .map_err(bridge)?;
        let result = async {
            let directory = DirectoryClient::new(
                scope.require(DIRECTORY).await?,
                scope.context(),
            )?;
            let repository = directory
                .open(path.to_owned().into())
                .await?
                .map_err(|error| {
                    composition_compat::Error::Script(format!("{error:?}"))
                })?
                .ok_or_else(|| {
                    composition_compat::Error::Script(
                        "missing repository".into(),
                    )
                })?;
            RepositoryClient::new(repository.object, scope.context())
        }
        .await;
        match result {
            Ok(client) => Ok((scope, client)),
            Err(error) => {
                scope.close().await.map_err(bridge)?;
                Err(bridge(error))
            }
        }
    }
    pub async fn status(&self, path: &Path) -> Result<Option<Status>> {
        let (scope, repository) = self.read(path).await?;
        let result = repository
            .status()
            .await
            .map_err(bridge)
            .and_then(|result| result)
            .map(Some);
        scope.close().await.map_err(bridge)?;
        result
    }
    pub async fn list(&self, path: &Path) -> Result<Vec<Workspace>> {
        let (scope, repository) = self.read(path).await?;
        let result = repository
            .list()
            .await
            .map_err(bridge)
            .and_then(|result| result);
        scope.close().await.map_err(bridge)?;
        result
    }
    async fn write(
        &self,
        path: &Path,
    ) -> Result<(composition_host::Scope, WritableRepositoryClient)> {
        let scope = self
            .0
            .scope("vcs.fixture.write", vec![WRITABLE_DIRECTORY.into()])
            .await
            .map_err(bridge)?;
        let result = async {
            let directory = WritableDirectoryClient::new(
                scope.require(WRITABLE_DIRECTORY).await?,
                scope.context(),
            )?;
            let repository = directory
                .open(path.to_owned().into())
                .await?
                .map_err(|error| {
                    composition_compat::Error::Script(format!("{error:?}"))
                })?
                .ok_or_else(|| {
                    composition_compat::Error::Script(
                        "missing repository".into(),
                    )
                })?;
            WritableRepositoryClient::new(repository.object, scope.context())
        }
        .await;
        match result {
            Ok(client) => Ok((scope, client)),
            Err(error) => {
                scope.close().await.map_err(bridge)?;
                Err(bridge(error))
            }
        }
    }
    pub async fn create(
        &self,
        root: &Path,
        destination: &Path,
        cancel: &CancellationToken,
    ) -> Result<Workspace> {
        let (scope, repository) = self.write(root).await?;
        let (control, guard) =
            export(&self.0, scope.context(), cancel).map_err(bridge)?;
        let result = repository
            .create(
                destination.to_owned().into(),
                ServiceRef::new(control.into()).map_err(bridge)?,
            )
            .await
            .map_err(bridge)
            .and_then(|result| result);
        drop(guard);
        scope.close().await.map_err(bridge)?;
        result
    }
    pub async fn retire(
        &self,
        root: &Path,
        workspace: Workspace,
        cancel: &CancellationToken,
    ) -> Result<()> {
        let (scope, repository) = self.write(root).await?;
        let (control, guard) =
            export(&self.0, scope.context(), cancel).map_err(bridge)?;
        let result = repository
            .retire(workspace, ServiceRef::new(control.into()).map_err(bridge)?)
            .await
            .map_err(bridge)
            .and_then(|result| result);
        drop(guard);
        scope.close().await.map_err(bridge)?;
        result
    }
}
fn bridge(error: composition_compat::Error) -> Failure {
    Failure::Io(error.to_string())
}
pub struct Cancellation(CancellationToken);
impl Drop for Cancellation {
    fn drop(&mut self) {
        self.0.cancel();
    }
}
pub fn export(
    application: &Application,
    owner: composition_compat::GuestContext,
    parent: &CancellationToken,
) -> composition_compat::Result<(composition_compat::Object, Cancellation)> {
    let token = parent.child_token();
    let probe = token.clone();
    let object =
        Rc::new(control::Probe(Rc::new(move || Ok(probe.is_cancelled()))))
            .export(&application.executor(), owner)?;
    Ok((object, Cancellation(token)))
}
