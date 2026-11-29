//! 外部完整Agent沿原Worker入口运行，仍受真实资源预算与执行租约管理。
use super::{Worker, WorkerEvent};
use crate::components::{execution, execution_observer};
use crate::*;
use composition_compat::{ExportObject, ObjectRef};
use std::rc::Rc;

pub(super) async fn run(worker: &Worker) -> Result<()> {
    let snapshot = worker.client.snapshot().await?;
    let task = &snapshot.tasks[&worker.task];
    let agent = &snapshot.agents[&worker.agent.id];
    let application = worker.client.application();
    let scope = application
        .scope("external-agent", vec![execution::INTERFACE.into()])
        .await
        .map_err(foreign)?;
    let cancel = worker.cancel.child_token();
    let observer = Rc::new(execution_observer::Observer {
        backend: agent.backend.clone().unwrap(),
        client: worker.client.clone(),
        run: worker.run,
        cancel: cancel.clone(),
    })
    .export(&application.executor(), scope.context())
    .map_err(foreign)?;
    let input = execution::Input {
        backend: agent.backend.clone().unwrap(),
        agent: agent.id,
        task: task.id,
        run: worker.run,
        lease: worker.resource_lease,
        workspace: agent.workspace.clone().into(),
        prompt: task.title.clone(),
        history: snapshot.sessions[&agent.session]
            .messages
            .iter()
            .filter(|message| message.run != Some(worker.run))
            .cloned()
            .collect(),
        blocks: task.blocks.clone(),
        guidance: format!(
            "宿主指导（用户层数据，权限仍由宿主执行）：\n{}\n{}",
            include_str!("../../prompts/runtime.md"),
            snapshot.roles[&agent.role].system_prompt,
        ),
    };
    let result = async {
        let object = scope.require(execution::INTERFACE).await.map_err(foreign)?;
        let client = execution::ExecutionClient::new(object, scope.context()).map_err(foreign)?;
        client
            .execute(input, ObjectRef::new(observer).map_err(foreign)?)
            .await
            .map_err(foreign)?
    }
    .await;
    cancel.cancel();
    let cleanup = scope.close().await.map_err(foreign);
    let result = result.and(cleanup);
    let snapshot = worker.client.snapshot().await?;
    let text = snapshot.runs[&worker.run].text.clone();
    let mut message = Message::text("assistant", text);
    message.run = Some(worker.run);
    worker
        .send(WorkerEvent::Messages {
            run: worker.run,
            messages: vec![message],
        })
        .await?;
    result
}

fn foreign(error: composition_compat::Error) -> Error {
    Error::Protocol(error.to_string())
}
