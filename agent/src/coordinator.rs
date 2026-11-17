use crate::*;
use std::collections::BTreeMap;
use tokio::sync::{broadcast, mpsc, oneshot, watch};
use tokio_util::sync::CancellationToken;

pub(crate) enum Input {
    Command(Command, oneshot::Sender<Result<Id>>),
    Snapshot(oneshot::Sender<Snapshot>),
    Worker(crate::runner::WorkerEvent),
    Stop(oneshot::Sender<Result<()>>),
}
#[derive(Clone)]
pub struct Client {
    owns_host: bool,
    ready: watch::Receiver<Option<Result<()>>>,
    application: Application,
    pub(crate) tx: mpsc::Sender<Input>,
    events: broadcast::Sender<Event>,
}
impl Client {
    pub(crate) async fn wait_ready(&self) -> Result<()> {
        let mut ready = self.ready.clone();
        loop {
            let state = ready.borrow().clone();
            if let Some(state) = state {
                return state;
            }
            ready.changed().await.map_err(|_| Error::Interrupted)?;
        }
    }
    pub fn application(&self) -> Application {
        self.application.clone()
    }
    pub async fn command(&self, command: Command) -> Result<Id> {
        crate::components::coordinator::command(self, command).await
    }
    pub(crate) async fn raw_command(&self, command: Command) -> Result<Id> {
        if let Command::CreateWorkspace { root, destination } = command {
            create_worktree(&workspace_root(&root)?, &destination).await?;
            return Ok(0);
        }
        let (tx, rx) = oneshot::channel();
        self.tx
            .send(Input::Command(command, tx))
            .await
            .map_err(|_| Error::Interrupted)?;
        rx.await.map_err(|_| Error::Interrupted)?
    }
    pub async fn snapshot(&self) -> Result<Snapshot> {
        crate::components::coordinator::snapshot(self).await
    }
    pub(crate) async fn raw_snapshot(&self) -> Result<Snapshot> {
        let (tx, rx) = oneshot::channel();
        self.tx
            .send(Input::Snapshot(tx))
            .await
            .map_err(|_| Error::Interrupted)?;
        rx.await.map_err(|_| Error::Interrupted)
    }
    /// Subscribe BEFORE reading a snapshot; discard events <= its sequence. A
    /// lagged bounded receiver must resnapshot rather than lose business facts.
    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.events.subscribe()
    }
    pub async fn shutdown(&self) -> Result<()> {
        let result = self.raw_shutdown().await;
        if self.owns_host {
            result.and(
                self.application
                    .shutdown()
                    .await
                    .map_err(|error| Error::Protocol(error.to_string())),
            )
        } else {
            result
        }
    }
    pub(crate) async fn raw_shutdown(&self) -> Result<()> {
        let (tx, rx) = oneshot::channel();
        self.tx
            .send(Input::Stop(tx))
            .await
            .map_err(|_| Error::Interrupted)?;
        rx.await.map_err(|_| Error::Interrupted)?
    }
}
pub(crate) struct Control {
    pub cancel: CancellationToken,
    pub pause: bool,
    pub handoff: Option<Id>,
}
pub(crate) struct Engine {
    pub snapshot: Snapshot,
    pub config: Config,
    pub models: Models,
    pub tools: Tools,
    pub journal: Journal,
    pub client: Client,
    pub events: broadcast::Sender<Event>,
    pub controls: BTreeMap<Id, Control>,
    pub answers: BTreeMap<Id, oneshot::Sender<String>>,
    pub stopping: bool,
    pub stop_waiters: Vec<oneshot::Sender<Result<()>>>,
    pub lua: LuaTools,
    pub registrations: BTreeMap<String, Registration>,
    pub storage_error: Option<Error>,
}
/// Start within LocalSet. The coordinator owns state; model/tool futures are
/// separate cooperative tasks and report facts back over a bounded channel.
pub fn start(
    config: Config,
    models: Models,
    tools: Tools,
    journal: Journal,
    snapshot: Snapshot,
) -> Result<Client> {
    start_host(
        Application::new(),
        true,
        config,
        models,
        tools,
        journal,
        snapshot,
    )
}
pub fn start_in_application(
    application: Application,
    config: Config,
    models: Models,
    tools: Tools,
    journal: Journal,
    snapshot: Snapshot,
) -> Result<Client> {
    start_host(application, false, config, models, tools, journal, snapshot)
}
fn start_host(
    application: Application,
    owns_host: bool,
    config: Config,
    models: Models,
    tools: Tools,
    mut journal: Journal,
    mut snapshot: Snapshot,
) -> Result<Client> {
    config.validate()?;
    tools.attach(application.clone())?;
    let models = models
        .into_iter()
        .map(|(name, model)| {
            (
                name,
                std::rc::Rc::new(crate::model_limit::LimitedModel {
                    inner: model,
                    slots: std::sync::Arc::new(tokio::sync::Semaphore::new(config.max_per_model)),
                }) as std::rc::Rc<dyn Model>,
            )
        })
        .collect::<Models>();
    if config
        .roles
        .iter()
        .any(|r| r.system_prompt.trim().is_empty())
    {
        return Err(Error::Configuration(
            "resolve prompt files with Config::load before starting".into(),
        ));
    }
    snapshot.roles.clear();
    for role in &config.roles {
        snapshot.roles.insert(role.name.clone(), role.clone());
    }
    for agent in snapshot.agents.values() {
        if !snapshot.roles.contains_key(&agent.role)
            || !models.contains_key(&agent.model)
            || !snapshot.sessions.contains_key(&agent.session)
        {
            return Err(Error::Configuration(
                "recovered agent references missing role/model/session".into(),
            ));
        }
    }
    for task in snapshot.tasks.values() {
        if task
            .assigned
            .is_some_and(|id| !snapshot.agents.contains_key(&id))
            || task
                .dependencies
                .iter()
                .any(|id| !snapshot.tasks.contains_key(id))
        {
            return Err(Error::Configuration(
                "recovered task has invalid references".into(),
            ));
        }
    }
    let (tx, mut rx) = mpsc::channel(128);
    let (events, _) = broadcast::channel(256);
    let (ready, readiness) = watch::channel(None);
    let (done, completion) = watch::channel(None);
    let client = Client {
        owns_host,
        ready: readiness,
        application: application.clone(),
        tx,
        events: events.clone(),
    };
    let lua = LuaTools::in_application(application.clone())?;
    let mut registrations = BTreeMap::new();
    for definition in &config.lua_tools {
        snapshot.lua_tools.retain(|d| d.name != definition.name);
        snapshot.lua_tools.push(definition.clone());
    }
    for definition in &snapshot.lua_tools {
        registrations.insert(
            definition.name.clone(),
            lua.register(&tools, definition.spec(), definition.source.clone())?,
        );
    }
    journal.append(&snapshot)?;
    let engine = Engine {
        snapshot,
        config,
        models,
        tools,
        journal,
        client: client.clone(),
        events,
        controls: BTreeMap::new(),
        answers: BTreeMap::new(),
        stopping: false,
        stop_waiters: vec![],
        lua,
        registrations,
        storage_error: None,
    };
    tokio::task::spawn_local(async move {
        let mut lifetime = ActorLifetime {
            done,
            completed: false,
        };
        let mut engine = engine;
        if let Err(error) = application.start().await {
            engine.storage_error = Some(Error::Protocol(error.to_string()));
            engine.stopping = true;
        }
        if !engine.stopping {
            match crate::components::model::install(
                &application,
                std::mem::take(&mut engine.models),
            )
            .await
            {
                Ok(models) => engine.models = models,
                Err(error) => {
                    engine.storage_error = Some(error);
                    engine.stopping = true;
                }
            }
        }
        if !engine.stopping
            && let Err(error) = crate::components::context::install(&application).await
        {
            engine.storage_error = Some(error);
            engine.stopping = true;
        }
        if !engine.stopping
            && let Err(error) = engine.tools.ready().await
        {
            engine.storage_error = Some(error);
            engine.stopping = true;
        }
        if !engine.stopping
            && let Err(error) = crate::components::coordinator::install(
                &application,
                engine.client.clone(),
                completion,
            )
            .await
        {
            engine.storage_error = Some(error);
            engine.stopping = true;
        }
        if !engine.stopping
            && let Err(error) =
                crate::components::policy::install(&application, engine.client.clone()).await
        {
            engine.storage_error = Some(error);
            engine.stopping = true;
        }
        let _ = ready.send(Some(engine.storage_error.clone().map_or(Ok(()), Err)));
        engine.publish(EventKind::Changed);
        while let Some(input) = rx.recv().await {
            match input {
                Input::Command(command, reply) => {
                    let kind = command.kind();
                    let result = if engine.stopping {
                        Err(Error::Interrupted)
                    } else {
                        engine.command(command)
                    };
                    let result = engine.storage_error.clone().map_or(result, Err);
                    match &result {
                        Ok(id) => tracing::info!(
                            event = "command_confirmed",
                            command = kind,
                            id,
                            "调度命令已确认"
                        ),
                        Err(error) => tracing::warn!(
                            event = "command_rejected",
                            command = kind,
                            error_kind = error.kind(),
                            "调度命令被拒绝"
                        ),
                    }
                    let _ = reply.send(result);
                }
                Input::Snapshot(reply) => {
                    if let Ok(components) = engine.lua.status().await {
                        engine.snapshot.components = components;
                    }
                    let _ = reply.send(engine.snapshot.clone());
                }
                Input::Worker(event) => engine.worker(event),
                Input::Stop(reply) => {
                    tracing::info!(
                        event = "shutdown_requested",
                        active_runs = engine.controls.len(),
                        "正在关闭协调器"
                    );
                    engine.stopping = true;
                    engine.stop_waiters.push(reply);
                    for control in engine.controls.values_mut() {
                        control.pause = false;
                        control.handoff = None;
                        control.cancel.cancel();
                    }
                }
            }
            engine.schedule();
            if engine.stopping && engine.controls.is_empty() {
                let result = engine
                    .journal
                    .append(&engine.snapshot)
                    .and(engine.lua.close().await);
                tracing::info!(
                    event = "shutdown_completed",
                    success = result.is_ok(),
                    "协调器收尾完成"
                );
                for reply in engine.stop_waiters.drain(..) {
                    let _ = reply.send(result.clone());
                }
                break;
            }
        }
        lifetime.completed = true;
    });
    Ok(client)
}
struct ActorLifetime {
    done: watch::Sender<Option<Result<()>>>,
    completed: bool,
}
impl Drop for ActorLifetime {
    fn drop(&mut self) {
        let result = if self.completed {
            Ok(())
        } else {
            Err(Error::Protocol("协调器任务非正常终止".into()))
        };
        let _ = self.done.send(Some(result));
    }
}
impl Engine {
    pub(crate) fn task_allows(&self, task: Id, name: &str, permission: &Permission) -> bool {
        let mut current = Some(task);
        while let Some(id) = current {
            let t = &self.snapshot.tasks[&id];
            if t.authority
                .as_ref()
                .is_some_and(|v| !v.iter().any(|n| n == name))
                || t.ceiling
                    .as_ref()
                    .is_some_and(|r| !r.allows(name, permission))
            {
                return false;
            }
            if let Some(agent) = t.assigned {
                let role = &self.snapshot.roles[&self.snapshot.agents[&agent].role];
                if !role.allows(name, permission) {
                    return false;
                }
            }
            current = t.parent;
        }
        true
    }
    pub(crate) fn id(&mut self) -> Id {
        self.snapshot.next_id += 1;
        self.snapshot.next_id
    }
    pub(crate) fn publish(&mut self, kind: EventKind) {
        self.snapshot.catalog = self.tools.snapshot();
        self.snapshot.sequence += 1;
        if !matches!(
            kind,
            EventKind::TextDelta { .. } | EventKind::ToolProgress { .. }
        ) && let Err(error) = self.journal.append(&self.snapshot)
        {
            self.storage_error = Some(error.clone());
            tracing::error!(
                event = "journal_write_failed",
                error_kind = error.kind(),
                "业务 Journal 写入失败，停止接受新工作"
            );
            self.snapshot.notices.push(error.to_string());
            self.stopping = true;
            for control in self.controls.values_mut() {
                control.pause = false;
                control.handoff = None;
                control.cancel.cancel();
            }
        }
        let _ = self.events.send(Event {
            sequence: self.snapshot.sequence,
            kind,
        });
    }
    pub(crate) fn check_revision(&self, id: Id, revision: u64) -> Result<&Task> {
        let task = self
            .snapshot
            .tasks
            .get(&id)
            .ok_or_else(|| Error::Unknown(format!("task {id}")))?;
        if task.revision != revision {
            return Err(Error::Conflict {
                expected: revision,
                actual: task.revision,
            });
        }
        Ok(task)
    }
    pub(crate) fn command_internal(&mut self, command: Command) -> Result<Id> {
        self.command(command)
    }
    pub(crate) fn assign_internal(&mut self, task: Id, agent: Id) {
        self.assign(task, agent);
    }
    pub(crate) fn check_agent(&self, agent: Id, task: Id) -> Result<()> {
        let a = self
            .snapshot
            .agents
            .get(&agent)
            .ok_or_else(|| Error::Unknown("agent".into()))?;
        if let Some(ceiling) = &self.snapshot.tasks[&task].ceiling {
            let role = &self.snapshot.roles[&a.role];
            if (role.write && !ceiling.write)
                || (role.execute && !ceiling.execute)
                || (role.manage && !ceiling.manage)
            {
                return Err(Error::PermissionDenied(
                    "delegation cannot widen execution permissions".into(),
                ));
            }
        }
        if let Some(authority) = &self.snapshot.tasks[&task].authority
            && self.snapshot.roles[&a.role]
                .tools
                .iter()
                .any(|t| !authority.contains(t))
        {
            return Err(Error::PermissionDenied(
                "delegation cannot widen tool authority".into(),
            ));
        }
        Ok(())
    }
    pub(crate) fn assign(&mut self, task: Id, agent: Id) {
        for a in self.snapshot.agents.values_mut() {
            a.queue.retain(|id| *id != task);
        }
        let t = self.snapshot.tasks.get_mut(&task).unwrap();
        t.assigned = Some(agent);
        t.state = TaskState::Queued;
        t.revision += 1;
        t.lease += 1;
        t.error = None;
        self.snapshot
            .agents
            .get_mut(&agent)
            .unwrap()
            .queue
            .push(task);
    }
    pub(crate) fn cancel(&mut self, id: Id, cascade: bool) -> Result<()> {
        if cascade {
            let children = self
                .snapshot
                .tasks
                .values()
                .filter(|t| t.parent == Some(id))
                .map(|t| t.id)
                .collect::<Vec<_>>();
            for child in children {
                self.cancel(child, true)?;
            }
        }
        let t = self
            .snapshot
            .tasks
            .get_mut(&id)
            .ok_or_else(|| Error::Unknown("task".into()))?;
        if t.state.terminal() {
            return Ok(());
        }
        let run = t
            .attempts
            .last()
            .copied()
            .filter(|r| self.controls.contains_key(r));
        if let Some(run) = run {
            let control = self.controls.get_mut(&run).unwrap();
            control.pause = false;
            control.handoff = None;
            control.cancel.cancel();
            t.state = TaskState::Cancelling;
        } else {
            t.state = TaskState::Cancelled;
        }
        t.revision += 1;
        Ok(())
    }
    pub(crate) fn builder(&self) -> ContextBuilder {
        ContextBuilder {
            limit: self.config.context_limit,
            output_reserve: self.config.output_reserve,
            margin: 512,
        }
    }
}
