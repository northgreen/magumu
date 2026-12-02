//! 可导出的服务对象；公开边界仅包含 PortableValue 和受管 ObjectRef。
use super::*;
use crate::{Application, protocol::PathValue};
use composition_compat::{
    ExportObject, GuestContext, LocalExecutor, Object, component_interface,
    portable::{CallContext, ServiceObject, ServiceRef},
};

/// 只读目录，取得的仓库对象永远没有修改方法。
#[derive(composition_host::Component)]
pub struct Directory {
    #[input]
    backend: Rc<dyn Backend>,
}
#[component_interface(
    namespace = "vcs",
    name = "directory",
    version = 1,
    portable
)]
impl Directory {
    /// 探测目录当前身份；无仓库为 None，工具故障保留稳定 Failure。
    pub async fn probe(
        &self,
        path: PathValue,
    ) -> composition_compat::Result<Result<Option<Status>>> {
        let path = path.try_into()?;
        let output = match self.backend.open(path).await {
            Ok(Some(repository)) => repository.status().await.map(Some),
            Ok(None) => Ok(None),
            Err(error) => Err(error),
        };
        Ok(output)
    }
    /// 发现目录所属的仓库，JJ 与 Git 共置时选择 JJ。
    pub async fn open(
        &self,
        caller: CallContext,
        path: PathValue,
    ) -> composition_compat::Result<Result<Option<ServiceRef<Repository>>>>
    {
        let path = path.try_into()?;
        let backend = match self.backend.open(path).await {
            Ok(Some(backend)) => backend,
            Ok(None) => return Ok(Ok(None)),
            Err(error) => return Ok(Err(error)),
        };
        let object = caller.publish(Rc::new(Repository { backend }))?;
        Ok(Ok(Some(ServiceRef::new(object)?)))
    }
}

/// 固定根的只读仓库句柄，无法通过参数跳转其他仓库。
pub struct Repository {
    backend: Rc<dyn RepositoryBackend>,
}
#[component_interface(
    namespace = "vcs",
    name = "repository",
    version = 1,
    portable
)]
impl Repository {
    /// 可取消状态读取；取消观察使用与写操作相同的受管对象。
    pub async fn status_cancellable(
        &self,
        caller: CallContext,
        control: ServiceRef<control::Probe>,
    ) -> composition_compat::Result<Result<Status>> {
        let control =
            control::ProbeClient::new(control.object, caller.clone())?;
        let cancel = CancellationToken::new();
        let operation = self.backend.status_with_cancel(cancel.clone());
        Ok(cancellable(operation, control, caller, cancel).await)
    }
    /// 查询身份；子进程故障与无提交分别表示。
    pub async fn status(&self) -> composition_compat::Result<Result<Status>> {
        Ok(self.backend.status().await)
    }
    /// 返回同仓库的已登记工作区。
    pub async fn list(
        &self,
    ) -> composition_compat::Result<Result<Vec<Workspace>>> {
        Ok(self.backend.list().await)
    }
}

/// 显式写授权目录，与只读目录使用独立的 core 接口权限。
#[derive(composition_host::Component)]
pub struct WritableDirectory {
    #[input]
    backend: Rc<dyn Backend>,
}
#[component_interface(
    namespace = "vcs",
    name = "writable_directory",
    version = 1,
    portable
)]
impl WritableDirectory {
    /// 取得限于此根的写句柄；调用者必须具有写目录能力。
    pub async fn open(
        &self,
        caller: CallContext,
        path: PathValue,
    ) -> composition_compat::Result<
        Result<Option<ServiceRef<WritableRepository>>>,
    > {
        let path = path.try_into()?;
        let backend = match self.backend.open(path).await {
            Ok(Some(backend)) => backend,
            Ok(None) => return Ok(Ok(None)),
            Err(error) => return Ok(Err(error)),
        };
        let object = caller.publish(Rc::new(WritableRepository { backend }))?;
        Ok(Ok(Some(ServiceRef::new(object)?)))
    }
}

/// 固定根的写句柄，进程和锁留在提供者。
pub struct WritableRepository {
    backend: Rc<dyn RepositoryBackend>,
}
#[component_interface(
    namespace = "vcs",
    name = "writable_repository",
    version = 1,
    portable
)]
impl WritableRepository {
    /// 创建隔离工作区，取消完成前检查并回收安全的部分创建。
    pub async fn create(
        &self,
        caller: CallContext,
        destination: PathValue,
        control: ServiceRef<control::Probe>,
    ) -> composition_compat::Result<Result<Workspace>> {
        let destination = destination.try_into()?;
        let control =
            control::ProbeClient::new(control.object, caller.clone())?;
        let cancel = CancellationToken::new();
        let operation = self.backend.create(destination, cancel.clone());
        Ok(cancellable(operation, control, caller, cancel).await)
    }
    /// 创建新提交，提交信息按一个 argv 传递，取消后禁止自动重试。
    pub async fn commit(
        &self,
        caller: CallContext,
        message: String,
        control: ServiceRef<control::Probe>,
    ) -> composition_compat::Result<Result<Status>> {
        let control =
            control::ProbeClient::new(control.object, caller.clone())?;
        let cancel = CancellationToken::new();
        let operation = self.backend.commit(message, cancel.clone());
        Ok(cancellable(operation, control, caller, cancel).await)
    }
    /// 回收干净隔离工作区；拒绝主工作区、脏目录及外部仓库路径。
    pub async fn retire(
        &self,
        caller: CallContext,
        workspace: Workspace,
        control: ServiceRef<control::Probe>,
    ) -> composition_compat::Result<Result<()>> {
        let control =
            control::ProbeClient::new(control.object, caller.clone())?;
        let cancel = CancellationToken::new();
        let operation = self.backend.retire(workspace, cancel.clone());
        Ok(cancellable(operation, control, caller, cancel).await)
    }
}

async fn cancellable<T>(
    operation: LocalBoxFuture<'_, Result<T>>,
    control: control::ProbeClient,
    context: CallContext,
    cancel: CancellationToken,
) -> Result<T> {
    if control
        .is_cancelled()
        .await
        .map_err(|error| Failure::Io(format!("VCS 取消观察失败：{error}")))?
    {
        return Err(Failure::Cancelled);
    }
    tokio::pin!(operation);
    tokio::select! {
        biased;
        observed = control::wait(control, context) => {
            cancel.cancel();
            let result = operation.await;
            observed.map_err(|error| Failure::Io(format!("VCS 取消观察失败：{error}")))?;
            result
        }
        result = &mut operation => result,
    }
}

/// 将只读提供者导出为通用 Object；用于原生/Lua/FFI 同源装配。
pub fn export_directory(
    backend: Rc<dyn Backend>,
    executor: &LocalExecutor,
    owner: GuestContext,
) -> composition_compat::Result<Object> {
    Rc::new(Directory { backend }).export(executor, owner)
}

/// 导出独立写能力；宿主须单独授权此对象。
pub fn export_writable_directory(
    backend: Rc<dyn Backend>,
    executor: &LocalExecutor,
    owner: GuestContext,
) -> composition_compat::Result<Object> {
    Rc::new(WritableDirectory { backend }).export(executor, owner)
}

/// 传输中立目录导出；模块后端只持有自己的实现与真实调用上下文。
pub fn publish_directories(
    backend: Rc<dyn Backend>,
    context: CallContext,
) -> composition_compat::Result<Vec<ServiceObject>> {
    Ok(vec![
        context.publish(Rc::new(Directory {
            backend: backend.clone(),
        }))?,
        context.publish(Rc::new(WritableDirectory { backend }))?,
    ])
}

/// 安装指定后端；已装配的外部提供者保留其实现和权限。
pub async fn install_backend(
    application: &Application,
    backend: Rc<dyn Backend>,
) -> crate::Result<()> {
    // 所有既有契约先完整验证，再装配缺少的服务，避免混入半套提供者。
    for expected in [Directory::contract(), WritableDirectory::contract()] {
        if let Ok(previous) =
            application.interfaces().describe(&expected.interface.key())
            && previous.fingerprint().map_err(bridge)?
                != expected.fingerprint().map_err(bridge)?
        {
            return Err(crate::Error::Configuration(
                "VCS 契约指纹不匹配".into(),
            ));
        }
    }
    if application.interfaces().describe(DIRECTORY).is_err() {
        application
            .install::<Directory>(DirectoryInputs {
                backend: backend.clone(),
            })
            .await
            .map_err(bridge)?;
    }
    if application
        .interfaces()
        .describe(WRITABLE_DIRECTORY)
        .is_err()
    {
        application
            .install::<WritableDirectory>(WritableDirectoryInputs { backend })
            .await
            .map_err(bridge)?;
    }
    Ok(())
}

/// 保留已装配的外部提供者；缺少模块时安装明确返回缺失错误的门面。
/// 宿主只持有契约，不在此静态构造 Git/JJ 进程后端。
pub async fn install(application: &Application) -> crate::Result<()> {
    install_backend(application, Rc::new(UnavailableBackend)).await
}

struct UnavailableBackend;
impl Backend for UnavailableBackend {
    fn open(
        &self,
        _: PathBuf,
    ) -> LocalBoxFuture<'_, Result<Option<Rc<dyn RepositoryBackend>>>> {
        Box::pin(async {
            Err(Failure::MissingExecutable(
                "OfficialVcsModuleMissing".into(),
            ))
        })
    }
}
