//! VCS合同；Git/Jujutsu进程实现由vcs-provider持有。
use composition_compat::portable::{CallContext, ServiceRef};
use composition_compat::{ComponentValue, LocalFuture, PortableValue};
use composition_compat::{component_interface, path::PathValue};
use std::rc::Rc;

pub const DIRECTORY: &str = "vcs.directory/v1";
pub const WRITABLE_DIRECTORY: &str = "vcs.writable_directory/v1";

#[derive(Clone, Copy, Debug, PartialEq, Eq, ComponentValue, PortableValue)]
#[component_value(name = "vcs.kind", version = 1)]
pub enum Kind {
    /// Git工作树。
    Git,
    /// Jujutsu工作区。
    Jujutsu,
}
#[derive(Clone, Debug, PartialEq, Eq, ComponentValue, PortableValue)]
#[component_value(name = "vcs.failure", version = 1)]
pub enum Failure {
    InvalidPath,
    NotRepository,
    DestinationExists,
    Dirty,
    NotManaged,
    Cancelled,
    MissingExecutable(String),
    Io(String),
    Process {
        program: String,
        code: Option<i32>,
        stderr: String,
    },
    InvalidOutput,
    CleanupRequired(PathValue),
}
pub type Result<T> = std::result::Result<T, Failure>;

#[derive(Clone, Debug, PartialEq, Eq, ComponentValue, PortableValue)]
#[component_value(name = "vcs.status", version = 1)]
pub struct Status {
    pub root: PathValue,
    pub kind: Kind,
    pub commit: Option<String>,
    pub change: Option<String>,
    pub dirty: bool,
}
#[derive(Clone, Debug, PartialEq, Eq, ComponentValue, PortableValue)]
#[component_value(name = "vcs.workspace", version = 1)]
pub struct Workspace {
    pub name: String,
    pub path: PathValue,
}

/// 实现回调仅保留在提供者，调用能力经core传递。
pub type Handler<I, O> = Rc<
    dyn Fn(
        CallContext,
        I,
    ) -> LocalFuture<composition_compat::Result<Result<O>>>,
>;

pub mod control {
    use super::*;
    /// 单次同步状态探针，适于跨ABI调用的独立排空。
    pub struct Probe(pub Rc<dyn Fn() -> composition_compat::Result<bool>>);
    #[component_interface(
        namespace = "vcs",
        name = "cancellation",
        version = 1,
        portable
    )]
    impl Probe {
        pub fn is_cancelled(&self) -> composition_compat::Result<bool> {
            (self.0)()
        }
    }
}

pub struct Directory {
    pub probe: Handler<PathValue, Option<Status>>,
    pub open: Handler<PathValue, Option<ServiceRef<Repository>>>,
}
#[component_interface(
    namespace = "vcs",
    name = "directory",
    version = 1,
    portable
)]
impl Directory {
    pub async fn probe(
        &self,
        ctx: CallContext,
        path: PathValue,
    ) -> composition_compat::Result<Result<Option<Status>>> {
        (self.probe)(ctx, path).await
    }
    pub async fn open(
        &self,
        ctx: CallContext,
        path: PathValue,
    ) -> composition_compat::Result<Result<Option<ServiceRef<Repository>>>>
    {
        (self.open)(ctx, path).await
    }
}
pub struct Repository {
    pub status: Handler<(), Status>,
    pub status_cancellable: Handler<ServiceRef<control::Probe>, Status>,
    pub list: Handler<(), Vec<Workspace>>,
}
#[component_interface(
    namespace = "vcs",
    name = "repository",
    version = 1,
    portable
)]
impl Repository {
    pub async fn status(
        &self,
        ctx: CallContext,
    ) -> composition_compat::Result<Result<Status>> {
        (self.status)(ctx, ()).await
    }
    pub async fn status_cancellable(
        &self,
        ctx: CallContext,
        control: ServiceRef<control::Probe>,
    ) -> composition_compat::Result<Result<Status>> {
        (self.status_cancellable)(ctx, control).await
    }
    pub async fn list(
        &self,
        ctx: CallContext,
    ) -> composition_compat::Result<Result<Vec<Workspace>>> {
        (self.list)(ctx, ()).await
    }
}
pub struct WritableDirectory(
    pub Handler<PathValue, Option<ServiceRef<WritableRepository>>>,
);
#[component_interface(
    namespace = "vcs",
    name = "writable_directory",
    version = 1,
    portable
)]
impl WritableDirectory {
    pub async fn open(
        &self,
        ctx: CallContext,
        path: PathValue,
    ) -> composition_compat::Result<
        Result<Option<ServiceRef<WritableRepository>>>,
    > {
        (self.0)(ctx, path).await
    }
}
pub struct WritableRepository {
    pub create: Handler<(PathValue, ServiceRef<control::Probe>), Workspace>,
    pub commit: Handler<(String, ServiceRef<control::Probe>), Status>,
    pub retire: Handler<(Workspace, ServiceRef<control::Probe>), ()>,
}
#[component_interface(
    namespace = "vcs",
    name = "writable_repository",
    version = 1,
    portable
)]
impl WritableRepository {
    pub async fn create(
        &self,
        ctx: CallContext,
        destination: PathValue,
        control: ServiceRef<control::Probe>,
    ) -> composition_compat::Result<Result<Workspace>> {
        (self.create)(ctx, (destination, control)).await
    }
    pub async fn commit(
        &self,
        ctx: CallContext,
        message: String,
        control: ServiceRef<control::Probe>,
    ) -> composition_compat::Result<Result<Status>> {
        (self.commit)(ctx, (message, control)).await
    }
    pub async fn retire(
        &self,
        ctx: CallContext,
        workspace: Workspace,
        control: ServiceRef<control::Probe>,
    ) -> composition_compat::Result<Result<()>> {
        (self.retire)(ctx, (workspace, control)).await
    }
}
