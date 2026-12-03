//! 生成前及 Provider 重试的同一持久任务预算门；独立客户端保留既有费用权威。
use super::{TaskAdmission, bridge};
use crate::*;
use std::rc::Rc;

pub(super) async fn task_admission(
    application: &Application,
    model: &str,
    request: &mut ModelRequest,
) -> Result<Option<TaskAdmission>> {
    let Some(run) = request.audit.as_ref().and_then(|audit| audit.run) else {
        return Ok(None);
    };
    let interface = crate::components::coordinator::INTERFACE;
    if application.interfaces().describe(interface).is_err()
        || application
            .provider(interface)
            .await
            .map_err(bridge)?
            .is_none()
    {
        return Ok(None);
    }
    let input = super::count_interface(
        application,
        model,
        TokenInput::Request {
            messages: request.messages.clone(),
            tools: request.tools.clone(),
        },
    )
    .await? as u64;
    let output =
        admit(application, run, input, request.output_limit, false).await?;
    request.output_limit = output;
    let application = application.clone();
    Ok(Some(Rc::new(move || {
        let application = application.clone();
        Box::pin(async move {
            admit(&application, run, input, output, true)
                .await
                .map(|_| ())
        })
    })))
}

async fn admit(
    application: &Application,
    run: Id,
    input: u64,
    output: Option<usize>,
    retry: bool,
) -> Result<Option<usize>> {
    let interface = crate::components::coordinator::INTERFACE;
    let scope = application
        .scope("task.model.admission", vec![interface.into()])
        .await
        .map_err(bridge)?;
    let result = async {
        let object = scope.require(interface).await.map_err(bridge)?;
        let client =
            crate::components::coordinator::CoordinatorServiceClient::new(
                object,
                scope.context(),
            )
            .map_err(bridge)?;
        client
            .admit_model(run, input, output, retry)
            .await
            .map_err(bridge)?
    }
    .await;
    let cleanup = scope.close().await.map_err(bridge);
    result.and_then(|value| cleanup.map(|_| value))
}
