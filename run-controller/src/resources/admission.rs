//! 重资源操作的真实风险确认；许可仅属于当前工具、执行与观测修订。
use super::*;
use crate::{Error, Permission, Result, ToolCall, ToolSpec, runner::Worker};

/// 仅在可信Question回答之后创建，模型工具及公开组件没有签发入口。
pub(crate) struct Permit {
    reason: ResourceError,
    revision: u64,
}
pub(crate) async fn prepare(
    worker: &Worker,
    spec: &ToolSpec,
    call: &ToolCall,
) -> Result<Option<Permit>> {
    if !matches!(spec.permission, Permission::Write | Permission::Execute)
        || spec.name.starts_with("resource.")
    {
        return Ok(None);
    }
    let (scope, resource) =
        runtime::bound(&worker.client.application(), worker.run).await?;
    loop {
        resource.capacity().await.map_err(bridge)?;
        let reason = match resource.admit().await.map_err(bridge)? {
            Ok(()) => {
                scope.close().await.map_err(bridge)?;
                return Ok(None);
            }
            Err(
                reason @ (ResourceError::DiskLow
                | ResourceError::ObservationUnknown),
            ) => reason,
            Err(reason) => {
                scope.close().await.map_err(bridge)?;
                return Err(Error::Resource(reason));
            }
        };
        let pending = crate::components::policy::resource_confirmation(
            &worker.client,
            worker.run,
            spec.clone(),
            call.clone(),
            reason.clone(),
        )
        .await?;
        let answer = pending.wait(&worker.cancel).await?;
        let crate::components::policy::Answer::User { text } = answer else {
            return Err(Error::PermissionDenied("资源确认回答类型无效".into()));
        };
        match text.trim() {
            "allow_once" => {
                let status = resource
                    .status()
                    .await
                    .map_err(bridge)?
                    .map_err(runtime::failure)?;
                scope.close().await.map_err(bridge)?;
                return Ok(Some(Permit {
                    reason,
                    revision: status.revision,
                }));
            }
            "recheck" => continue,
            _ => {
                scope.close().await.map_err(bridge)?;
                return Err(Error::PermissionDenied(
                    "资源风险操作被用户拒绝".into(),
                ));
            }
        }
    }
}
/// 真正持锁后的第二次准入；普通批准、YOLO和别的工具许可均无法代替。
pub(crate) async fn check(
    application: &crate::Application,
    run: crate::Id,
    permit: Option<Permit>,
) -> Result<()> {
    let (scope, resource) = runtime::bound(application, run).await?;
    resource.capacity().await.map_err(bridge)?;
    let decision = resource.admit().await.map_err(bridge)?;
    let result = match decision {
        Ok(()) => Ok(()),
        Err(reason) => {
            let status = resource
                .status()
                .await
                .map_err(bridge)?
                .map_err(runtime::failure)?;
            if permit.is_some_and(|permit| {
                permit.reason == reason && permit.revision == status.revision
            }) {
                Ok(())
            } else {
                Err(Error::Resource(reason))
            }
        }
    };
    let closed = scope.close().await.map_err(bridge);
    result.and(closed)
}
