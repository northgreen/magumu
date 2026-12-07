//! 受管客户端合同与真实后端委托；状态和注册权由宿主持有。
use crate::*;
use composition_compat::{
    Contract, GuestContext, ObjectRef, TypedEffect, component_interface,
};

use crate::protocol::PathValue;
use futures_util::future::LocalBoxFuture;
use std::rc::Rc;
pub const INTERFACE: &str = "agent.workspace/v3";
/// 返回类型化路径解析和锁回执契约
pub fn contract() -> Contract {
    WorkspaceService::contract()
}

/// 宿主提供的WorkspaceService真实操作。
pub trait WorkspaceServiceBackend {
    /// 委托受管操作 list。
    fn list(
        &self,
        caller: GuestContext,
        root: PathValue,
    ) -> LocalBoxFuture<
        '_,
        composition_compat::Result<Result<Vec<crate::vcs::Workspace>>>,
    >;
    /// 委托受管操作 retire。
    fn retire(
        &self,
        caller: GuestContext,
        root: PathValue,
        workspace: crate::vcs::Workspace,
        control: ObjectRef<crate::vcs::control::Probe>,
    ) -> LocalBoxFuture<'_, composition_compat::Result<TypedEffect<Result<()>>>>;
    /// 委托受管操作 acquire。
    fn acquire(
        &self,
        context: GuestContext,
        root: PathValue,
        control: ObjectRef<super::control::CancellationService>,
    ) -> LocalBoxFuture<'_, composition_compat::Result<TypedEffect<Result<()>>>>;
    /// 委托受管操作 resolve。
    fn resolve(
        &self,
        root: PathValue,
        path: String,
        writing: bool,
    ) -> composition_compat::Result<Result<PathValue>>;
    /// 委托受管操作 complete。
    fn complete(
        &self,
        root: PathValue,
        prefix: String,
    ) -> LocalBoxFuture<'_, composition_compat::Result<Result<Option<String>>>>;
    /// 委托受管操作 create。
    fn create(
        &self,
        caller: GuestContext,
        root: PathValue,
        destination: PathValue,
        control: ObjectRef<crate::vcs::control::Probe>,
    ) -> LocalBoxFuture<
        '_,
        composition_compat::Result<TypedEffect<Result<crate::vcs::Workspace>>>,
    >;
}
/// 只持有后端委托的WorkspaceService公开合同。
pub struct WorkspaceService {
    backend: Rc<dyn WorkspaceServiceBackend>,
}
impl WorkspaceService {
    /// 绑定真实宿主后端。
    pub fn new(backend: Rc<dyn WorkspaceServiceBackend>) -> Self {
        Self { backend }
    }
}
#[component_interface(namespace = "agent", name = "workspace", version = 3)]
impl WorkspaceService {
    /// 经真实后端执行 list。
    pub async fn list(
        &self,
        caller: GuestContext,
        root: PathValue,
    ) -> composition_compat::Result<Result<Vec<crate::vcs::Workspace>>> {
        self.backend.list(caller, root).await
    }
    /// 经真实后端执行 retire。
    pub async fn retire(
        &self,
        caller: GuestContext,
        root: PathValue,
        workspace: crate::vcs::Workspace,
        control: ObjectRef<crate::vcs::control::Probe>,
    ) -> composition_compat::Result<TypedEffect<Result<()>>> {
        self.backend.retire(caller, root, workspace, control).await
    }
    /// 经真实后端执行 acquire。
    pub async fn acquire(
        &self,
        context: GuestContext,
        root: PathValue,
        control: ObjectRef<super::control::CancellationService>,
    ) -> composition_compat::Result<TypedEffect<Result<()>>> {
        self.backend.acquire(context, root, control).await
    }
    /// 经真实后端执行 resolve。
    pub fn resolve(
        &self,
        root: PathValue,
        path: String,
        writing: bool,
    ) -> composition_compat::Result<Result<PathValue>> {
        self.backend.resolve(root, path, writing)
    }
    /// 经真实后端执行 complete。
    pub async fn complete(
        &self,
        root: PathValue,
        prefix: String,
    ) -> composition_compat::Result<Result<Option<String>>> {
        self.backend.complete(root, prefix).await
    }
    /// 经真实后端执行 create。
    pub async fn create(
        &self,
        caller: GuestContext,
        root: PathValue,
        destination: PathValue,
        control: ObjectRef<crate::vcs::control::Probe>,
    ) -> composition_compat::Result<TypedEffect<Result<crate::vcs::Workspace>>>
    {
        self.backend
            .create(caller, root, destination, control)
            .await
    }
}

use composition_compat::ExportObject;
