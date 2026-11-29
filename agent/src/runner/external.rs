//! 外部完整Agent沿原Worker入口运行，仍受真实资源预算与执行租约管理。
use super::{Worker, WorkerEvent};
use crate::components::{execution, execution_observer};
use crate::*;
use composition_compat::{ExportObject, ObjectRef};
use std::rc::Rc;

pub(super) async fn run(worker: &Worker) -> Result<()> {
    crate::capability::service::snapshot(&worker.client.application()).await?;
    let (reply, prepared) = tokio::sync::oneshot::channel();
    worker
        .send(WorkerEvent::ExternalPrepare {
            run: worker.run,
            reply,
        })
        .await?;
    let bridge = prepared.await.map_err(|_| Error::Interrupted)??;
    let snapshot = worker.client.snapshot().await?;
    let task = &snapshot.tasks[&worker.task];
    let agent = &snapshot.agents[&worker.agent.id];
    let application = worker.client.application();
    let scope = application
        .scope("external-agent", vec![execution::INTERFACE.into()])
        .await
        .map_err(foreign)?;
    let cancel = worker.cancel.child_token();
    let finished = tokio_util::sync::CancellationToken::new();
    let observer = Rc::new(execution_observer::Observer {
        bridge,
        backend: agent.backend.clone().unwrap(),
        client: worker.client.clone(),
        run: worker.run,
        cancel: cancel.clone(),
        finished: finished.clone(),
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
    // 正常完成优先于取消，避免向即将退役的调用域发起迟到回调。
    finished.cancel();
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

impl crate::coordinator::Engine {
    /// 只冻结显式选中的bridge，不调用模型Prepare或分配第二个Run。
    pub(super) fn prepare_external(&mut self, run: Id) -> Result<Option<ToolSpec>> {
        let execution = self.snapshot.runs.get(&run).ok_or(Error::Cancelled)?;
        let agent = &self.snapshot.agents[&execution.agent];
        let task = &self.snapshot.tasks[&execution.task];
        let control = self.controls.get(&run).ok_or(Error::Cancelled)?;
        if agent.backend.is_none()
            || task.lease != execution.lease
            || task.assigned != Some(agent.id)
            || control.cancel.is_cancelled()
        {
            return Err(Error::Cancelled);
        }
        let mut selection = self
            .capabilities
            .resolve(&self.snapshot.roles[&agent.role])?;
        selection.tools.retain(|tool| tool.name == "acp.bridge");
        let bridge = selection
            .contains("acp.bridge")
            .then(execution_observer::bridge_spec);
        let control = self.controls.get_mut(&run).unwrap();
        control.selection = selection;
        if let Some(spec) = &bridge {
            control
                .generations
                .insert(spec.name.clone(), spec.generation);
        }
        self.snapshot.runs.get_mut(&run).unwrap().tools = bridge.iter().cloned().collect();
        Ok(bridge)
    }
}

fn foreign(error: composition_compat::Error) -> Error {
    Error::Protocol(error.to_string())
}
