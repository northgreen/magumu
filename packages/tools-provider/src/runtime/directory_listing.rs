use super::ToolContext;
use crate::{Error, Result};
use composition_compat::{
    ComponentValue, Error as CompatError, ExportObject, GuestContext,
    Requirement, Shape, Value, active_context, component_interface,
    portable::TransportCapability,
};
use composition_host::{Application, PreparedAssembly};
use std::{collections::BTreeMap, path::PathBuf, rc::Rc, sync::Arc};
use tokio_util::sync::CancellationToken;

struct AuthorizedDirectory {
    path: PathBuf,
    cancel: CancellationToken,
}

impl ComponentValue for AuthorizedDirectory {
    fn shape(_: &mut BTreeMap<String, Shape>) -> Shape {
        Shape::Dynamic
    }

    fn into_value(self) -> composition_compat::Result<Value> {
        // The typed lease stays in-process; wire values cannot reconstruct it.
        Ok(Value::Transport(
            TransportCapability::new(0, 0, false, None)
                .with_lease(Arc::new(self)),
        ))
    }

    fn from_value(value: Value) -> composition_compat::Result<Self> {
        let Value::Transport(capability) = value else {
            return Err(CompatError::ValueType("authorized directory"));
        };
        let lease = capability
            .lease::<Self>()
            .ok_or(CompatError::ValueType("authorized directory"))?;
        Ok(Self {
            path: lease.path.clone(),
            cancel: lease.cancel.clone(),
        })
    }
}

struct Filesystem;

#[component_interface(
    namespace = "tools",
    name = "directory_listing",
    version = 1
)]
impl Filesystem {
    /// 枚举工作区已解析的目录。
    pub async fn list(
        &self,
        _caller: GuestContext,
        directory: AuthorizedDirectory,
    ) -> composition_compat::Result<Result<Vec<String>>> {
        Ok(read_entries(directory).await)
    }
}

pub(super) fn prepare() -> composition_compat::Result<PreparedAssembly> {
    PreparedAssembly::new(vec![Filesystem::contract()], vec![], |owner, ex| {
        Box::pin(
            async move { Ok(vec![Rc::new(Filesystem).export(&ex, owner)?]) },
        )
    })
}

#[derive(Clone)]
pub(super) enum DirectoryListing {
    Direct,
    Managed(Application),
}

impl DirectoryListing {
    pub(super) async fn list(
        self,
        ctx: &ToolContext,
        path: String,
    ) -> Result<Vec<String>> {
        let directory = AuthorizedDirectory {
            path: ctx.resolve(path, false).await?,
            cancel: ctx.cancel.clone(),
        };
        match self {
            Self::Direct => read_entries(directory).await,
            Self::Managed(app) => list_managed(&app, directory).await,
        }
    }
}

async fn list_managed(
    app: &Application,
    directory: AuthorizedDirectory,
) -> Result<Vec<String>> {
    let caller =
        active_context().ok_or(CompatError::ValueType("tool caller"))?;
    let interface = Filesystem::interface_id().key();
    let scope = app
        .scope_in_with_requirements(
            &caller,
            "fs.list.resource",
            vec![Requirement::optional(interface.clone())],
        )
        .await?;
    let result = async {
        let object =
            scope.context().require_optional_object(&interface).await?;
        let object =
            object.ok_or_else(|| Error::ToolUnavailable("fs.list".into()))?;
        FilesystemClient::new(object, scope.context())?
            .list(directory)
            .await?
    }
    .await;
    let closed = scope.close().await;
    let entries = result?;
    closed?;
    Ok(entries)
}

async fn read_entries(directory: AuthorizedDirectory) -> Result<Vec<String>> {
    if directory.cancel.is_cancelled() {
        return Err(Error::Cancelled);
    }
    let opened = tokio::fs::read_dir(directory.path).await;
    if directory.cancel.is_cancelled() {
        return Err(Error::Cancelled);
    }
    let mut dir = opened?;
    let mut entries = Vec::new();
    loop {
        let next = dir.next_entry().await;
        if directory.cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let Some(entry) = next? else { break };
        if entries.len() >= 4096 {
            return Err(Error::Io("directory exceeds 4096 entries".into()));
        }
        entries.push(entry.file_name().to_string_lossy().into_owned());
    }
    entries.sort();
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn managed_listing_uses_current_component_and_rejects_raw_paths() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let app = Application::new();
                app.start().await.unwrap();
                let installed =
                    app.install_prepared(prepare().unwrap()).await.unwrap();
                let interface = Filesystem::interface_id().key();
                let caller = app.scope("test.list", vec![]).await.unwrap();
                let root = tempfile::tempdir().unwrap();
                std::fs::write(root.path().join("z"), []).unwrap();
                std::fs::create_dir(root.path().join("a")).unwrap();
                let request = || AuthorizedDirectory {
                    path: root.path().to_owned(),
                    cancel: CancellationToken::new(),
                };
                let list = || {
                    composition_compat::in_context(
                        caller.context(),
                        list_managed(&app, request()),
                    )
                };
                assert_eq!(list().await.unwrap(), ["a", "z"]);
                rejects_raw_path(&app, &interface, root.path()).await;

                installed.retire().await.unwrap();
                assert_eq!(
                    list().await,
                    Err(Error::ToolUnavailable("fs.list".into()))
                );
                let replacement =
                    app.install_prepared(prepare().unwrap()).await.unwrap();
                assert_ne!(installed.component, replacement.component);
                assert_eq!(list().await.unwrap(), ["a", "z"]);

                caller.close().await.unwrap();
                app.shutdown().await.unwrap();
            })
            .await;
    }

    async fn rejects_raw_path(
        app: &Application,
        key: &str,
        path: &std::path::Path,
    ) {
        let scope = app.scope("test.forge", vec![key.into()]).await.unwrap();
        let object = scope.require(key).await.unwrap();
        for forged in [
            Value::String(path.to_string_lossy().into()),
            Value::Transport(TransportCapability::new(0, 0, false, None)),
        ] {
            let result = scope.call(&object, "list", vec![forged]).await;
            assert!(
                matches!(
                    result,
                    Err(CompatError::Core(composition_core::Error::ActivationFailed(ref message)))
                        if message == "ValueType(\"authorized directory\")"
                ),
                "unexpected rejection: {result:?}"
            );
        }
        scope.close().await.unwrap();
    }

    #[tokio::test]
    async fn local_enumeration_preserves_io_and_cancellation_errors() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("file");
        std::fs::write(&path, []).unwrap();
        let cancel = CancellationToken::new();
        assert!(matches!(
            read_entries(AuthorizedDirectory {
                path,
                cancel: cancel.clone()
            })
            .await,
            Err(Error::Io(_))
        ));
        let empty = root.path().join("empty");
        std::fs::create_dir(&empty).unwrap();
        cancel.cancel();
        let directory = AuthorizedDirectory {
            path: empty,
            cancel,
        };
        assert_eq!(read_entries(directory).await, Err(Error::Cancelled));
    }
}
