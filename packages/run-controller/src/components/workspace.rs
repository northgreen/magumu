//! 工作区路径与互斥的应用级权威，所有工具共享同一锁实例
use crate::protocol::PathValue;
use crate::*;
use composition_compat::{
    Contract, ExportObject, GuestContext, Object, ObjectRef, TypedEffect,
    component_interface,
};
use std::{
    cell::RefCell, collections::BTreeMap, path::PathBuf, rc::Rc, sync::Arc,
};
use tokio::sync::Mutex;

mod create_candidate;
use create_candidate::WorkspaceCreateCandidateClient;
#[cfg(test)]
mod tests {
    use super::*;
    use composition_compat::{InterfaceId, Method, Shape};
    #[test]
    fn generated_workspace_rejects_previous_wire_contract() {
        let previous = Contract {
            interface: InterfaceId {
                namespace: "agent".into(),
                name: "workspace".into(),
                major: 1,
            },
            types: BTreeMap::new(),
            methods: BTreeMap::from([
                (
                    "complete".into(),
                    Method {
                        arguments: vec![Shape::String, Shape::String],
                        output: Shape::String,
                    },
                ),
                (
                    "acquire".into(),
                    Method {
                        arguments: vec![
                            Shape::String,
                            Shape::Object(InterfaceId {
                                namespace: "agent".into(),
                                name: "cancellation".into(),
                                major: 1,
                            }),
                        ],
                        output: Shape::String,
                    },
                ),
                (
                    "resolve".into(),
                    Method {
                        arguments: vec![
                            Shape::String,
                            Shape::String,
                            Shape::Bool,
                        ],
                        output: Shape::String,
                    },
                ),
                (
                    "create".into(),
                    Method {
                        arguments: vec![Shape::String, Shape::String],
                        output: Shape::String,
                    },
                ),
            ]),
        };
        assert_ne!(
            contract().fingerprint().unwrap(),
            previous.fingerprint().unwrap()
        );
    }
}
/// 应用级规范路径与工作区互斥服务的固定接口
pub const INTERFACE: &str = "agent.workspace/v3";
/// 返回类型化路径解析和锁回执契约
pub fn contract() -> Contract {
    WorkspaceService::contract()
}
fn bridge(error: composition_compat::Error) -> Error {
    Error::Protocol(format!("工作区组件调用失败：{error}"))
}
#[derive(composition_host::Component)]
struct WorkspaceService {
    #[inject]
    vcs: crate::vcs::WritableDirectoryClient,
    #[inject]
    directory: crate::vcs::DirectoryClient,
    #[inject]
    create_candidate: WorkspaceCreateCandidateClient,
    #[input]
    locks: Rc<RefCell<BTreeMap<PathBuf, Arc<Mutex<()>>>>>,
}
#[component_interface(namespace = "agent", name = "workspace", version = 3)]
impl WorkspaceService {
    pub async fn list(
        &self,
        caller: GuestContext,
        root: PathValue,
    ) -> composition_compat::Result<Result<Vec<crate::vcs::Workspace>>> {
        let output = async {
            let directory = self.directory.in_context(caller.clone());
            let repository = directory
                .open(root)
                .await
                .map_err(bridge)?
                .map_err(crate::vcs::agent_error)?
                .ok_or_else(|| {
                    crate::vcs::agent_error(crate::vcs::Failure::NotRepository)
                })?;
            crate::vcs::RepositoryClient::new(repository.object, caller)
                .map_err(bridge)?
                .list()
                .await
                .map_err(bridge)?
                .map_err(crate::vcs::agent_error)
        }
        .await;
        Ok(output)
    }
    pub async fn retire(
        &self,
        caller: GuestContext,
        root: PathValue,
        workspace: crate::vcs::Workspace,
        control: ObjectRef<crate::vcs::control::Probe>,
    ) -> composition_compat::Result<TypedEffect<Result<()>>> {
        let root: PathBuf = root.try_into()?;
        let root = match workspace_root(&root) {
            Ok(root) => root,
            Err(error) => return Ok(TypedEffect::read(Err(error))),
        };
        let target: PathBuf = workspace.path.clone().try_into()?;
        let target = match target.canonicalize() {
            Ok(path) => path,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                target
            }
            Err(error) => return Ok(TypedEffect::read(Err(error.into()))),
        };
        let guard = match self
            .lock_paths(&caller, &control, vec![root.clone(), target])
            .await?
        {
            Ok(guard) => guard,
            Err(error) => return Ok(TypedEffect::read(Err(error))),
        };
        let output = async {
            let directory = self.vcs.in_context(caller.clone());
            let repository = directory
                .open(root.into())
                .await
                .map_err(bridge)?
                .map_err(crate::vcs::agent_error)?
                .ok_or_else(|| {
                    crate::vcs::agent_error(crate::vcs::Failure::NotRepository)
                })?;
            crate::vcs::WritableRepositoryClient::new(repository.object, caller)
                .map_err(bridge)?
                .retire(
                    workspace,
                    composition_compat::portable::ServiceRef::new(
                        control.object.into(),
                    )
                    .map_err(bridge)?,
                )
                .await
                .map_err(bridge)?
                .map_err(crate::vcs::agent_error)
        }
        .await;
        Ok(TypedEffect::new(
            output,
            Box::new(move |_| {
                Box::pin(async move {
                    drop(guard);
                    Ok(())
                })
            }),
        ))
    }
    pub async fn acquire(
        &self,
        context: GuestContext,
        root: PathValue,
        control: ObjectRef<super::control::CancellationService>,
    ) -> composition_compat::Result<TypedEffect<Result<()>>> {
        let root: PathBuf = root.try_into()?;
        let root = match workspace_root(&root) {
            Ok(root) => root,
            Err(error) => return Ok(TypedEffect::read(Err(error))),
        };
        let control = super::control::CancellationServiceClient::new(
            control.object,
            context,
        )?;
        let lock = self.locks.borrow_mut().entry(root).or_default().clone();
        let guard = tokio::select! {
            biased;
            _ = control.wait() => return Ok(TypedEffect::read(Err(Error::Cancelled))),
            guard = lock.lock_owned() => guard,
        };
        Ok(TypedEffect::new(
            Ok(()),
            Box::new(move |_| {
                Box::pin(async move {
                    drop(guard);
                    Ok(())
                })
            }),
        ))
    }
    pub fn resolve(
        &self,
        root: PathValue,
        path: String,
        writing: bool,
    ) -> composition_compat::Result<Result<PathValue>> {
        let root: PathBuf = root.try_into()?;
        Ok(resolve(&root, &path, writing).map(PathValue::from))
    }
    pub async fn complete(
        &self,
        root: PathValue,
        prefix: String,
    ) -> composition_compat::Result<Result<Option<String>>> {
        let root: PathBuf = root.try_into()?;
        Ok(complete_path(&root, &prefix).await)
    }
    pub async fn create(
        &self,
        caller: GuestContext,
        root: PathValue,
        destination: PathValue,
        control: ObjectRef<crate::vcs::control::Probe>,
    ) -> composition_compat::Result<TypedEffect<Result<crate::vcs::Workspace>>>
    {
        let root: PathBuf = root.try_into()?;
        let root = match workspace_root(&root) {
            Ok(root) => root,
            Err(error) => return Ok(TypedEffect::read(Err(error))),
        };
        let observer = crate::vcs::control::ProbeClient::new(
            control.object.clone(),
            caller.clone(),
        )?;
        if observer.is_cancelled().await? {
            return Ok(TypedEffect::read(Err(Error::Cancelled)));
        }
        let candidate = self
            .create_candidate
            .in_context(caller.clone())
            .check_repository(root.clone().into())
            .await;
        if observer.is_cancelled().await? {
            return Ok(TypedEffect::read(Err(Error::Cancelled)));
        }
        if let Err(error) = candidate.map_err(bridge).and_then(|result| result)
        {
            return Ok(TypedEffect::read(Err(error)));
        }
        let guard = match self
            .lock_paths(&caller, &control, vec![root.clone()])
            .await?
        {
            Ok(guard) => guard,
            Err(error) => return Ok(TypedEffect::read(Err(error))),
        };
        let output = self
            .create_locked(caller, root.into(), destination, control, observer)
            .await;
        // 无论业务成功还是失败，锁回执都归真实调用 Scope，等待确认后释放。
        Ok(TypedEffect::new(
            output,
            Box::new(move |_| {
                Box::pin(async move {
                    drop(guard);
                    Ok(())
                })
            }),
        ))
    }
}
impl WorkspaceService {
    async fn create_locked(
        &self,
        caller: GuestContext,
        root: PathValue,
        destination: PathValue,
        control: ObjectRef<crate::vcs::control::Probe>,
        observer: crate::vcs::control::ProbeClient,
    ) -> Result<crate::vcs::Workspace> {
        if observer.is_cancelled().await.map_err(bridge)? {
            return Err(Error::Cancelled);
        }
        let repository = self.vcs.in_context(caller.clone()).open(root).await;
        if observer.is_cancelled().await.map_err(bridge)? {
            return Err(Error::Cancelled);
        }
        let repository = repository
            .map_err(bridge)?
            .map_err(crate::vcs::agent_error)?
            .ok_or_else(|| {
                crate::vcs::agent_error(crate::vcs::Failure::NotRepository)
            })?;
        crate::vcs::WritableRepositoryClient::new(repository.object, caller)
            .map_err(bridge)?
            .create(
                destination,
                composition_compat::portable::ServiceRef::new(
                    control.object.into(),
                )
                .map_err(bridge)?,
            )
            .await
            .map_err(bridge)?
            .map_err(crate::vcs::agent_error)
    }

    async fn lock_paths(
        &self,
        caller: &GuestContext,
        control: &ObjectRef<crate::vcs::control::Probe>,
        mut paths: Vec<PathBuf>,
    ) -> composition_compat::Result<Result<Vec<tokio::sync::OwnedMutexGuard<()>>>>
    {
        // 多根操作按规范路径排序，外部仓库的伪造请求同样无法形成锁环。
        paths.sort();
        paths.dedup();
        let locks: Vec<_> = paths
            .into_iter()
            .map(|path| {
                self.locks.borrow_mut().entry(path).or_default().clone()
            })
            .collect();
        let observer = crate::vcs::control::ProbeClient::new(
            control.object.clone(),
            caller.clone(),
        )?;
        let mut guards = vec![];
        for lock in locks {
            let guard = tokio::select! {
                biased;
                _ = crate::vcs::control::wait(observer.clone(), caller.clone().into()) => return Ok(Err(Error::Cancelled)),
                guard = lock.lock_owned() => guard,
            };
            guards.push(guard);
        }
        Ok(Ok(guards))
    }
}
pub(crate) async fn install(application: &Application) -> Result<()> {
    if let Ok(previous) =
        application.interfaces().describe_descriptor(INTERFACE)
    {
        if previous.fingerprint()
            != WorkspaceService::contract_descriptor()
                .map_err(bridge)?
                .fingerprint()
        {
            return Err(Error::Configuration("工作区契约不匹配".into()));
        }
        return Ok(());
    }
    let locks =
        Rc::new(RefCell::new(BTreeMap::<PathBuf, Arc<Mutex<()>>>::new()));
    crate::vcs::install(application).await?;
    create_candidate::install(application).await?;
    super::path_catalog::install(application).await?;
    application
        .install::<WorkspaceService>(WorkspaceServiceInputs { locks })
        .await
        .map_err(bridge)?;
    Ok(())
}
pub(crate) async fn create(
    application: &Application,
    root: PathBuf,
    destination: PathBuf,
) -> Result<()> {
    create_with_cancel(
        application,
        root,
        destination,
        &tokio_util::sync::CancellationToken::new(),
    )
    .await
    .map(|_| ())
}
pub(crate) async fn create_with_cancel(
    application: &Application,
    root: PathBuf,
    destination: PathBuf,
    cancel: &tokio_util::sync::CancellationToken,
) -> Result<crate::vcs::Workspace> {
    install(application).await?;
    let scope = application
        .scope("workspace.create", vec![INTERFACE.into()])
        .await
        .map_err(bridge)?;
    let result = async {
        let client = WorkspaceServiceClient::new(
            scope.require(INTERFACE).await.map_err(bridge)?,
            scope.context(),
        )
        .map_err(bridge)?;
        let (control, guard) =
            crate::vcs::control::export(application, scope.context(), cancel)?;
        let output = client
            .create(
                root.into(),
                destination.into(),
                ObjectRef::new(control).map_err(bridge)?,
            )
            .await;
        drop(guard);
        output.map_err(bridge)?
    }
    .await;
    let cleanup = scope.close().await.map_err(bridge);
    result.and_then(|workspace| cleanup.map(|_| workspace))
}
pub(crate) async fn list(
    application: &Application,
    root: PathBuf,
) -> Result<Vec<crate::vcs::Workspace>> {
    install(application).await?;
    let scope = application
        .scope("workspace.list", vec![INTERFACE.into()])
        .await
        .map_err(bridge)?;
    let result = async {
        let client = WorkspaceServiceClient::new(
            scope.require(INTERFACE).await.map_err(bridge)?,
            scope.context(),
        )
        .map_err(bridge)?;
        client.list(root.into()).await.map_err(bridge)?
    }
    .await;
    let cleanup = scope.close().await.map_err(bridge);
    result.and_then(|workspaces| cleanup.map(|()| workspaces))
}

pub(crate) async fn retire(
    application: &Application,
    root: PathBuf,
    workspace: crate::vcs::Workspace,
    cancel: &tokio_util::sync::CancellationToken,
) -> Result<()> {
    install(application).await?;
    let scope = application
        .scope("workspace.retire", vec![INTERFACE.into()])
        .await
        .map_err(bridge)?;
    let result = async {
        let client = WorkspaceServiceClient::new(
            scope.require(INTERFACE).await.map_err(bridge)?,
            scope.context(),
        )
        .map_err(bridge)?;
        let (control, guard) =
            crate::vcs::control::export(application, scope.context(), cancel)?;
        let result = client
            .retire(
                root.into(),
                workspace,
                ObjectRef::new(control).map_err(bridge)?,
            )
            .await;
        drop(guard);
        result.map_err(bridge)?
    }
    .await;
    let cleanup = scope.close().await.map_err(bridge);
    result.and(cleanup)
}
pub(crate) async fn resolve_tool(
    context: &ToolContext,
    path: String,
    writing: bool,
) -> Result<PathBuf> {
    let scope = super::tool::current_scope()
        .ok_or_else(|| Error::Protocol("文件工具缺少调用作用域".into()))?;
    let object = scope.require_object(INTERFACE).await.map_err(bridge)?;
    let client = WorkspaceServiceClient::new(object, scope).map_err(bridge)?;
    let output = client
        .resolve(context.workspace.clone().into(), path, writing)
        .await
        .map_err(bridge)?;
    output?.try_into().map_err(bridge)
}
async fn complete_path(
    root: &std::path::Path,
    prefix: &str,
) -> Result<Option<String>> {
    let relative = std::path::Path::new(prefix);
    let parent = relative
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or(std::path::Path::new("."));
    let parent_text = parent
        .to_str()
        .ok_or_else(|| Error::InvalidArguments("补全父路径不是UTF-8".into()))?;
    let path = resolve(root, parent_text, false)?;
    let name = relative
        .file_name()
        .unwrap_or_default()
        .to_str()
        .ok_or_else(|| Error::InvalidArguments("补全前缀不是UTF-8".into()))?;
    let mut entries = tokio::fs::read_dir(path).await?;
    let mut matches = vec![];
    let mut count = 0;
    while let Some(entry) = entries.next_entry().await? {
        count += 1;
        if count > 4096 {
            return Err(Error::Io("补全目录超过4096项".into()));
        }
        let value = entry
            .file_name()
            .into_string()
            .map_err(|_| Error::InvalidOutput("补全目录项不是UTF-8".into()))?;
        if value.starts_with(name) {
            matches.push(value);
        }
    }
    matches.sort();
    matches
        .first()
        .map(|name| {
            parent
                .join(name)
                .into_os_string()
                .into_string()
                .map_err(|_| Error::InvalidOutput("补全路径不是UTF-8".into()))
        })
        .transpose()
}
pub(crate) async fn acquire(
    context: &GuestContext,
    root: PathBuf,
    control: Object,
) -> Result<()> {
    let object = context.require_object(INTERFACE).await.map_err(bridge)?;
    let client =
        WorkspaceServiceClient::new(object, context.clone()).map_err(bridge)?;
    let control = ObjectRef::new(control).map_err(bridge)?;
    client.acquire(root.into(), control).await.map_err(bridge)?
}
