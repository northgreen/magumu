//! 外部完整Agent沿原Worker入口运行，仍受真实资源预算与执行租约管理。
use super::{Worker, WorkerEvent};
use crate::components::{execution, execution_observer};
use crate::*;
use composition_compat::{ExportObject, ObjectRef};
use std::rc::Rc;

/// Actor 冻结身份和规则，文件来源及语言在受管上下文服务中补齐。
pub(crate) struct Preparation {
    bridge: Option<ToolSpec>,
    system: PromptInstructions,
    live: String,
    builder: ContextBuilder,
}

pub(super) async fn run(worker: &Worker) -> Result<()> {
    crate::capability::service::snapshot(&worker.client.application()).await?;
    let (reply, prepared) = tokio::sync::oneshot::channel();
    worker
        .send(WorkerEvent::ExternalPrepare {
            run: worker.run,
            reply,
        })
        .await?;
    let prepared = prepared.await.map_err(|_| Error::Interrupted)??;
    let snapshot = worker.client.snapshot().await?;
    let task = snapshot.execution(worker.task).ok_or(Error::Cancelled)?;
    let agent = snapshot
        .agents
        .get(&worker.agent.id)
        .ok_or(Error::Cancelled)?;
    let session = snapshot
        .sessions
        .get(&agent.session)
        .ok_or(Error::Cancelled)?
        .clone();
    let application = worker.client.application();
    let guidance = crate::components::context::guidance(
        &application,
        crate::components::context::Projection {
            role: Some(agent.role.clone()),
            workspace: agent.workspace.clone().into(),
            session,
            builder: prepared.builder,
            system: prepared.system,
            live: prepared.live,
            tools: prepared.bridge.iter().cloned().collect(),
            model: agent.model.clone(),
        },
    )
    .await?;
    let scope = application
        .scope("external-agent", vec![execution::INTERFACE.into()])
        .await
        .map_err(foreign)?;
    let cancel = worker.cancel.child_token();
    let finished = tokio_util::sync::CancellationToken::new();
    let observer = Rc::new(execution_observer::Observer {
        bridge: prepared.bridge,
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
        history: snapshot
            .sessions
            .get(&agent.session)
            .ok_or(Error::Cancelled)?
            .messages
            .iter()
            .filter(|message| message.run != Some(worker.run))
            .cloned()
            .collect(),
        blocks: task.blocks.clone(),
        guidance,
    };
    let result = async {
        let object =
            scope.require(execution::INTERFACE).await.map_err(foreign)?;
        let client = execution::ExecutionClient::new(object, scope.context())
            .map_err(foreign)?;
        let (reply, confirmed) = tokio::sync::oneshot::channel();
        worker
            .send(WorkerEvent::ExternalAdmit {
                run: worker.run,
                lease: worker.lease,
                reply,
            })
            .await?;
        confirmed.await.map_err(|_| Error::Interrupted)??;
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
    if let Err(error) = &cleanup {
        worker
            .send(WorkerEvent::CleanupFailed {
                run: worker.run,
                error: error.clone(),
            })
            .await?;
    }
    let result = cleanup.and(result);
    let snapshot = worker.client.snapshot().await?;
    let text = snapshot
        .runs
        .get(&worker.run)
        .ok_or(Error::Cancelled)?
        .text
        .clone();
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
    /// 外部后端准入前核对真实租约，并提交冻结输入中的邮件身份。
    pub(super) fn admit_external_mail(
        &mut self,
        run: Id,
        lease: u64,
    ) -> Result<()> {
        let record = self.run_of(run)?;
        let agent = self.agent_of(record.agent)?;
        let execution = self
            .snapshot
            .execution(record.task)
            .ok_or(Error::Cancelled)?;
        let control = self.controls.get(&run).ok_or(Error::Cancelled)?;
        if record.lease != lease
            || execution.lease != lease
            || execution.assigned != Some(agent.id)
            || agent.backend.is_none()
            || control.cancel.is_cancelled()
            || control.stop.is_cancelled()
        {
            return Err(Error::Cancelled);
        }
        self.check_agent(agent.id, record.task)?;
        self.admit_mail(run, None);
        self.admit_workspace_recovery(run);
        Ok(())
    }

    /// 只冻结显式选中的bridge，不调用模型Prepare或分配第二个Run。
    pub(super) fn prepare_external(&mut self, run: Id) -> Result<Preparation> {
        self.ensure_workspace_available(self.run_of(run)?.agent)?;
        self.prepare_mail(run)?;
        let execution = self.run_of(run)?;
        let agent = self.agent_of(execution.agent)?;
        let task = self
            .snapshot
            .execution(execution.task)
            .ok_or(Error::Cancelled)?;
        let control = self.controls.get(&run).ok_or(Error::Cancelled)?;
        if agent.backend.is_none()
            || task.lease != execution.lease
            || task.assigned != Some(agent.id)
            || control.cancel.is_cancelled()
        {
            return Err(Error::Cancelled);
        }
        let mut selection =
            self.capabilities.resolve(self.role_of(&agent.role)?)?;
        selection.tools.retain(|tool| tool.name == "acp.bridge");
        let bridge = selection
            .contains("acp.bridge")
            .then(execution_observer::bridge_spec);
        let tools: Vec<_> = bridge.iter().cloned().collect();
        let system = self.managed_input_system(agent, &agent.model, &tools);
        let live = self.context_runtime(
            agent,
            self.snapshot.tasks.get(&execution.task),
            Some(run),
        );
        let builder = self.builder(&agent.model);
        let control = self.controls.get_mut(&run).unwrap();
        control.selection = selection;
        if let Some(spec) = &bridge {
            control
                .generations
                .insert(spec.name.clone(), spec.generation);
        }
        self.snapshot.runs.get_mut(&run).unwrap().tools =
            bridge.iter().cloned().collect();
        Ok(Preparation {
            bridge,
            system,
            live,
            builder,
        })
    }
}

fn foreign(error: composition_compat::Error) -> Error {
    Error::Protocol(error.to_string())
}
