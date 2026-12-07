//! Worker 私有的当前执行完成能力；对象归真实调用 Scope，未发布到全局目录。
use crate::coordinator::ActorClient as Client;
use crate::*;
use composition_compat::{ExportObject, component_interface};

struct BoundCompletion {
    client: Client,
    agent: Id,
    task: Id,
    run: Id,
    lease: u64,
}
#[component_interface(
    namespace = "agent",
    name = "bound_task_completion",
    version = 2
)]
impl BoundCompletion {
    /// 通用退出参数保持宿主绑定的真实身份。
    pub async fn exit(
        &self,
        action: TaskExit,
    ) -> composition_compat::Result<Result<TaskCompletion>> {
        let (reply, receiver) = tokio::sync::oneshot::channel();
        self.client
            .tx
            .send(crate::coordinator::Input::TaskExit {
                agent: self.agent,
                task: self.task,
                run: self.run,
                lease: self.lease,
                action,
                reply,
            })
            .await
            .map_err(|_| composition_compat::Error::Closed)?;
        Ok(receiver.await.unwrap_or(Err(Error::Interrupted)))
    }
    /// 参数只能是摘要，caller/task/run/lease 由 Worker 导出的对象固定。
    pub async fn complete(
        &self,
        summary: String,
    ) -> composition_compat::Result<Result<TaskCompletion>> {
        let (reply, receiver) = tokio::sync::oneshot::channel();
        self.client
            .tx
            .send(crate::coordinator::Input::CompleteTask {
                agent: self.agent,
                task: self.task,
                run: self.run,
                lease: self.lease,
                summary,
                reply,
            })
            .await
            .map_err(|_| composition_compat::Error::Closed)?;
        Ok(receiver.await.unwrap_or(Err(Error::Interrupted)))
    }
}
/// 真实完成调用经 core 的私有对象能力进入唯一 Actor，并等待其持久确认。
pub(crate) async fn complete(
    application: &Application,
    client: Client,
    agent: Id,
    task: Id,
    run: Id,
    lease: u64,
    action: TaskExit,
) -> Result<TaskCompletion> {
    let scope = application
        .scope("task.complete.bound", vec![])
        .await
        .map_err(bridge)?;
    let result = async {
        let object = std::rc::Rc::new(BoundCompletion {
            client,
            agent,
            task,
            run,
            lease,
        })
        .export(&application.executor(), scope.context())
        .map_err(bridge)?;
        BoundCompletionClient::new(object, scope.context())
            .map_err(bridge)?
            .exit(action)
            .await
            .map_err(bridge)?
    }
    .await;
    let cleanup = scope.close().await.map_err(bridge);
    result.and_then(|value| cleanup.map(|_| value))
}
fn bridge(error: composition_compat::Error) -> Error {
    Error::Protocol(format!("任务完成能力调用失败：{error}"))
}
