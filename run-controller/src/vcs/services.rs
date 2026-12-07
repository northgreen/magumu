//! Missing-module adapters publish tool-owned contracts, never process backends.
use super::*;
use crate::{Application, Error};
use composition_compat::{ExportObject, GuestContext, LocalExecutor, Object};
use std::rc::Rc;

fn unavailable<T>() -> magumu_tools_provider::vcs::Result<T> {
    Err(Failure::MissingExecutable(
        "OfficialVcsModuleMissing".into(),
    ))
}

#[derive(composition_host::Component)]
#[component(contracts=vec![Directory::contract()], exports=export_directory)]
struct MissingDirectory {}
fn export_directory(
    _: Rc<MissingDirectory>,
    owner: GuestContext,
    executor: LocalExecutor,
) -> composition_compat::Result<Vec<Object>> {
    let service = Directory {
        probe: Rc::new(|_, _| Box::pin(async { Ok(unavailable()) })),
        open: Rc::new(|_, _| Box::pin(async { Ok(unavailable()) })),
    };
    Ok(vec![Rc::new(service).export(&executor, owner)?])
}
#[derive(composition_host::Component)]
#[component(contracts=vec![WritableDirectory::contract()], exports=export_writable_directory)]
struct MissingWritableDirectory {}
fn export_writable_directory(
    _: Rc<MissingWritableDirectory>,
    owner: GuestContext,
    executor: LocalExecutor,
) -> composition_compat::Result<Vec<Object>> {
    let service = WritableDirectory(Rc::new(|_, _| {
        Box::pin(async { Ok(unavailable()) })
    }));
    Ok(vec![Rc::new(service).export(&executor, owner)?])
}

/// 核对目录合同指纹，仅为缺席接口安装固定 MissingExecutable 后备服务。
/// 已有官方提供者保持原身份，指纹冲突返回 Configuration。
pub async fn install(application: &Application) -> crate::Result<()> {
    for expected in [Directory::contract(), WritableDirectory::contract()] {
        if let Ok(previous) =
            application.interfaces().describe(&expected.interface.key())
            && previous.fingerprint().map_err(bridge)?
                != expected.fingerprint().map_err(bridge)?
        {
            return Err(Error::Configuration("VCS 契约指纹不匹配".into()));
        }
    }
    if application.interfaces().describe(DIRECTORY).is_err() {
        application
            .install::<MissingDirectory>(MissingDirectoryInputs {})
            .await
            .map_err(bridge)?;
    }
    if application
        .interfaces()
        .describe(WRITABLE_DIRECTORY)
        .is_err()
    {
        application
            .install::<MissingWritableDirectory>(
                MissingWritableDirectoryInputs {},
            )
            .await
            .map_err(bridge)?;
    }
    Ok(())
}
