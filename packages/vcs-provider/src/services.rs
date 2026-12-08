use crate::{Backend, RepositoryBackend};
use composition_compat::{
    ExportObject,
    portable::{CallContext, ServiceObject, ServiceRef},
};
use futures_util::future::LocalBoxFuture;
use magumu_tools_provider::vcs::*;
use std::rc::Rc;
use tokio_util::sync::CancellationToken;

fn directory(backend: Rc<dyn Backend>) -> Directory {
    let probe = backend.clone();
    Directory {
        probe: Rc::new(move |_, path| {
            let backend = probe.clone();
            Box::pin(async move {
                let path = path.try_into()?;
                Ok(match backend.open(path).await {
                    Ok(Some(repository)) => repository.status().await.map(Some),
                    Ok(None) => Ok(None),
                    Err(error) => Err(error),
                })
            })
        }),
        open: Rc::new(move |caller, path| {
            let backend = backend.clone();
            Box::pin(async move {
                let backend = match backend.open(path.try_into()?).await {
                    Ok(Some(backend)) => backend,
                    Ok(None) => return Ok(Ok(None)),
                    Err(error) => return Ok(Err(error)),
                };
                Ok(Ok(Some(ServiceRef::new(
                    caller.publish(Rc::new(repository(backend)))?,
                )?)))
            })
        }),
    }
}

fn repository(backend: Rc<dyn RepositoryBackend>) -> Repository {
    let status = backend.clone();
    let cancellable_status = backend.clone();
    Repository {
        status: Rc::new(move |_, ()| {
            let backend = status.clone();
            Box::pin(async move { Ok(backend.status().await) })
        }),
        status_cancellable: Rc::new(move |caller, control| {
            let backend = cancellable_status.clone();
            Box::pin(async move {
                let cancel = CancellationToken::new();
                let operation = backend.status_with_cancel(cancel.clone());
                Ok(cancellable(operation, control, caller, cancel).await)
            })
        }),
        list: Rc::new(move |_, ()| {
            let backend = backend.clone();
            Box::pin(async move { Ok(backend.list().await) })
        }),
    }
}

fn writable_directory(backend: Rc<dyn Backend>) -> WritableDirectory {
    WritableDirectory(Rc::new(move |caller, path| {
        let backend = backend.clone();
        Box::pin(async move {
            let backend = match backend.open(path.try_into()?).await {
                Ok(Some(backend)) => backend,
                Ok(None) => return Ok(Ok(None)),
                Err(error) => return Ok(Err(error)),
            };
            Ok(Ok(Some(ServiceRef::new(
                caller.publish(Rc::new(writable_repository(backend)))?,
            )?)))
        })
    }))
}

fn writable_repository(
    backend: Rc<dyn RepositoryBackend>,
) -> WritableRepository {
    let create = backend.clone();
    let commit = backend.clone();
    WritableRepository {
        create: Rc::new(move |caller, (path, control)| {
            let backend = create.clone();
            Box::pin(async move {
                let cancel = CancellationToken::new();
                let operation =
                    backend.create(path.try_into()?, cancel.clone());
                Ok(cancellable(operation, control, caller, cancel).await)
            })
        }),
        commit: Rc::new(move |caller, (message, control)| {
            let backend = commit.clone();
            Box::pin(async move {
                let cancel = CancellationToken::new();
                let operation = backend.commit(message, cancel.clone());
                Ok(cancellable(operation, control, caller, cancel).await)
            })
        }),
        retire: Rc::new(move |caller, (workspace, control)| {
            let backend = backend.clone();
            Box::pin(async move {
                let cancel = CancellationToken::new();
                let operation = backend.retire(workspace, cancel.clone());
                Ok(cancellable(operation, control, caller, cancel).await)
            })
        }),
    }
}

async fn cancellable<T>(
    operation: LocalBoxFuture<'_, Result<T>>,
    control: ServiceRef<control::Probe>,
    caller: CallContext,
    cancel: CancellationToken,
) -> Result<T> {
    let control = control::ProbeClient::new(control.object, caller.clone())
        .map_err(observation_error)?;
    if control.is_cancelled().await.map_err(observation_error)? {
        return Err(Failure::Cancelled);
    }
    let wait = async {
        loop {
            if control.is_cancelled().await? {
                return Ok(());
            }
            caller.sleep(10).await?;
        }
    };
    tokio::pin!(operation);
    tokio::select! {
        biased;
        observed = wait => {
            cancel.cancel();
            let result = operation.await;
            observed.map_err(observation_error)?;
            result
        }
        result = &mut operation => result,
    }
}
fn observation_error(error: composition_compat::Error) -> Failure {
    Failure::Io(format!("VCS 取消观察失败：{error}"))
}

/// 在提供的调用上下文中发布同源的只读、写入目录对象。
/// 两个对象共享后端及仓库锁，并绑定该上下文的提供者代码 owner 代次。
/// 调用方身份由各次请求上下文传递，派生仓库对象沿用提供者所有权。
pub fn publish_directories(
    backend: Rc<dyn Backend>,
    context: CallContext,
) -> composition_compat::Result<Vec<ServiceObject>> {
    Ok(vec![
        context.publish(Rc::new(directory(backend.clone())))?,
        context.publish(Rc::new(writable_directory(backend)))?,
    ])
}

#[derive(composition_host::Component)]
#[component(contracts=vec![Directory::contract()], exports=export_backend)]
struct BackendAssembly {
    #[input]
    backend: Rc<dyn Backend>,
}
fn export_backend(
    instance: Rc<BackendAssembly>,
    owner: composition_compat::GuestContext,
    executor: composition_compat::LocalExecutor,
) -> composition_compat::Result<Vec<composition_compat::Object>> {
    Ok(vec![
        Rc::new(directory(instance.backend.clone()))
            .export(&executor, owner)?,
    ])
}

#[derive(composition_host::Component)]
#[component(contracts=vec![WritableDirectory::contract()], exports=export_writer)]
struct WriterAssembly {
    #[input]
    backend: Rc<dyn Backend>,
}
fn export_writer(
    instance: Rc<WriterAssembly>,
    owner: composition_compat::GuestContext,
    executor: composition_compat::LocalExecutor,
) -> composition_compat::Result<Vec<composition_compat::Object>> {
    Ok(vec![
        Rc::new(writable_directory(instance.backend.clone()))
            .export(&executor, owner)?,
    ])
}

/// 向宿主 Application 装配缺失的只读与写入目录接口。
/// 装配前核对已有接口的契约指纹；已有兼容接口继续沿用原 owner。
pub async fn install_backend(
    application: &composition_host::Application,
    backend: Rc<dyn Backend>,
) -> composition_compat::Result<()> {
    for expected in [Directory::contract(), WritableDirectory::contract()] {
        if let Ok(previous) =
            application.interfaces().describe(&expected.interface.key())
            && previous.fingerprint()? != expected.fingerprint()?
        {
            return Err(composition_compat::Error::Script(
                "VCS 契约指纹不匹配".into(),
            ));
        }
    }
    if application.interfaces().describe(DIRECTORY).is_err() {
        application
            .install::<BackendAssembly>(BackendAssemblyInputs {
                backend: backend.clone(),
            })
            .await?;
    }
    if application
        .interfaces()
        .describe(WRITABLE_DIRECTORY)
        .is_err()
    {
        application
            .install::<WriterAssembly>(WriterAssemblyInputs { backend })
            .await?;
    }
    Ok(())
}
