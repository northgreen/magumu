use crate::*;
use std::collections::BTreeMap;
use tokio::sync::{broadcast, mpsc, oneshot};
use tokio_util::sync::CancellationToken;

pub(crate) enum Input {
    Command(Command, oneshot::Sender<Result<Id>>),
    Snapshot(oneshot::Sender<Snapshot>),
    Worker(crate::runner::WorkerEvent),
    Stop(oneshot::Sender<Result<()>>),
}
#[derive(Clone)]
pub struct Client {
    pub(crate) tx: mpsc::Sender<Input>,
    events: broadcast::Sender<Event>,
}
impl Client {
    pub async fn command(&self, command: Command) -> Result<Id> {
        let (tx, rx) = oneshot::channel();
        self.tx
            .send(Input::Command(command, tx))
            .await
            .map_err(|_| Error::Interrupted)?;
        rx.await.map_err(|_| Error::Interrupted)?
    }
    pub async fn snapshot(&self) -> Result<Snapshot> {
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
}
/// Start within LocalSet. The coordinator owns state; model/tool futures are
/// separate cooperative tasks and report facts back over a bounded channel.
pub fn start(
    config: Config,
    models: Models,
    tools: Tools,
    journal: Journal,
    mut snapshot: Snapshot,
) -> Result<Client> {
    config.validate()?;
    for role in &config.roles {
        snapshot.roles.insert(role.name.clone(), role.clone());
    }
    let (tx, mut rx) = mpsc::channel(128);
    let (events, _) = broadcast::channel(256);
    let client = Client {
        tx,
        events: events.clone(),
    };
    let lua = LuaTools::new()?;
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
    };
    tokio::task::spawn_local(async move {
        let mut engine = engine;
        while let Some(input) = rx.recv().await {
            match input {
                Input::Command(command, reply) => {
                    let result = if engine.stopping {
                        Err(Error::Interrupted)
                    } else {
                        engine.command(command)
                    };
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
                    engine.stopping = true;
                    engine.stop_waiters.push(reply);
                    for control in engine.controls.values() {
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
                for reply in engine.stop_waiters.drain(..) {
                    let _ = reply.send(result.clone());
                }
                break;
            }
        }
    });
    Ok(client)
}
impl Engine {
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
            self.snapshot.notices.push(error.to_string());
            self.stopping = true;
            for control in self.controls.values() {
                control.cancel.cancel();
            }
        }
        let _ = self.events.send(Event {
            sequence: self.snapshot.sequence,
            kind,
        });
    }
    fn check_revision(&self, id: Id, revision: u64) -> Result<&Task> {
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
    fn command(&mut self, command: Command) -> Result<Id> {
        match command {
            Command::LoadLua(definition) => {
                let registration =
                    self.lua
                        .register(&self.tools, definition.spec(), definition.source.clone())?;
                self.registrations
                    .insert(definition.name.clone(), registration);
                self.snapshot.lua_tools.push(definition);
                self.publish(EventKind::Changed);
                Ok(0)
            }
            Command::UnloadTool { name } => {
                self.registrations
                    .remove(&name)
                    .ok_or_else(|| Error::Unknown(name.clone()))?;
                self.snapshot.lua_tools.retain(|d| d.name != name);
                self.publish(EventKind::Changed);
                Ok(0)
            }
            Command::CreateAgent {
                name,
                role,
                model,
                workspace,
            } => {
                if !self.snapshot.roles.contains_key(&role)
                    || !self.models.contains_key(&model)
                    || name.trim().is_empty()
                {
                    return Err(Error::Configuration(
                        "unknown role/model or empty agent name".into(),
                    ));
                }
                let workspace = workspace_root(&workspace)?;
                let session = self.id();
                let id = self.id();
                self.snapshot.sessions.insert(
                    session,
                    Session {
                        id: session,
                        messages: vec![],
                        summaries: vec![],
                        context_tokens: 0,
                        context_revision: 0,
                    },
                );
                self.snapshot.agents.insert(
                    id,
                    Agent {
                        id,
                        name,
                        role,
                        model,
                        workspace,
                        session,
                        current: None,
                        queue: vec![],
                        revision: 0,
                    },
                );
                self.publish(EventKind::Changed);
                Ok(id)
            }
            Command::CreateTask {
                title,
                acceptance,
                parent,
                dependencies,
            } => {
                if title.trim().is_empty()
                    || parent.is_some_and(|id| !self.snapshot.tasks.contains_key(&id))
                    || dependencies
                        .iter()
                        .any(|id| !self.snapshot.tasks.contains_key(id))
                {
                    return Err(Error::Configuration(
                        "invalid task title/parent/dependency".into(),
                    ));
                }
                let authority = parent
                    .and_then(|p| self.snapshot.tasks[&p].assigned.map(|a| (p, a)))
                    .map(|(p, a)| {
                        let role = &self.snapshot.roles[&self.snapshot.agents[&a].role];
                        let inherited = self.snapshot.tasks[&p].authority.as_ref();
                        role.tools
                            .iter()
                            .filter(|name| inherited.is_none_or(|v| v.contains(name)))
                            .cloned()
                            .collect()
                    });
                let id = self.id();
                self.snapshot.tasks.insert(
                    id,
                    Task {
                        id,
                        title,
                        acceptance,
                        assigned: None,
                        parent,
                        dependencies,
                        state: TaskState::Unassigned,
                        revision: 0,
                        lease: 0,
                        attempts: vec![],
                        result: None,
                        error: None,
                        authority,
                    },
                );
                self.publish(EventKind::Changed);
                Ok(id)
            }
            Command::Assign {
                task,
                agent,
                revision,
            } => {
                let t = self.check_revision(task, revision)?;
                if !matches!(
                    t.state,
                    TaskState::Unassigned | TaskState::Blocked | TaskState::Paused
                ) {
                    return Err(Error::InvalidTransition(
                        "task is already owned; use handoff".into(),
                    ));
                }
                self.check_agent(agent, task)?;
                self.assign(task, agent);
                self.publish(EventKind::Changed);
                Ok(task)
            }
            Command::Pause { task, revision } => {
                let t = self.check_revision(task, revision)?;
                if matches!(t.state, TaskState::Running | TaskState::AwaitingInput) {
                    let run = *t.attempts.last().unwrap();
                    if let Some(control) = self.controls.get_mut(&run) {
                        control.pause = true;
                        control.cancel.cancel();
                    }
                    let t = self.snapshot.tasks.get_mut(&task).unwrap();
                    t.state = TaskState::Pausing;
                    t.revision += 1;
                } else if matches!(t.state, TaskState::Queued | TaskState::Blocked) {
                    let t = self.snapshot.tasks.get_mut(&task).unwrap();
                    t.state = TaskState::Paused;
                    t.revision += 1;
                } else {
                    return Err(Error::InvalidTransition("cannot pause".into()));
                }
                self.publish(EventKind::Changed);
                Ok(task)
            }
            Command::Resume { task, revision } => {
                let t = self.check_revision(task, revision)?;
                if t.state != TaskState::Paused {
                    return Err(Error::InvalidTransition("task not paused".into()));
                }
                let agent = t
                    .assigned
                    .ok_or_else(|| Error::InvalidTransition("unassigned".into()))?;
                self.assign(task, agent);
                self.publish(EventKind::Changed);
                Ok(task)
            }
            Command::Cancel {
                task,
                revision,
                cascade,
            } => {
                self.check_revision(task, revision)?;
                self.cancel(task, cascade)?;
                self.publish(EventKind::Changed);
                Ok(task)
            }
            Command::Handoff {
                task,
                agent,
                revision,
            } => {
                let t = self.check_revision(task, revision)?;
                if t.state.terminal() || t.state == TaskState::AwaitingReview {
                    return Err(Error::InvalidTransition(
                        "cannot handoff terminal task".into(),
                    ));
                }
                self.check_agent(agent, task)?;
                let current = self.snapshot.tasks[&task].attempts.last().copied();
                if let Some(run) = current.filter(|r| self.controls.contains_key(r)) {
                    let control = self.controls.get_mut(&run).unwrap();
                    control.handoff = Some(agent);
                    control.cancel.cancel();
                    let t = self.snapshot.tasks.get_mut(&task).unwrap();
                    t.state = TaskState::Cancelling;
                    t.revision += 1;
                } else {
                    self.assign(task, agent);
                }
                self.publish(EventKind::Changed);
                Ok(task)
            }
            Command::Accept { task, revision } => {
                let t = self.check_revision(task, revision)?;
                if t.state != TaskState::AwaitingReview {
                    return Err(Error::InvalidTransition("task not awaiting review".into()));
                }
                let t = self.snapshot.tasks.get_mut(&task).unwrap();
                t.state = TaskState::Completed;
                t.revision += 1;
                self.publish(EventKind::Changed);
                Ok(task)
            }
            Command::Rework {
                task,
                revision,
                instruction,
            } => {
                let t = self.check_revision(task, revision)?;
                if !matches!(
                    t.state,
                    TaskState::AwaitingReview | TaskState::Failed | TaskState::Interrupted
                ) {
                    return Err(Error::InvalidTransition("cannot rework".into()));
                }
                let agent = t
                    .assigned
                    .ok_or_else(|| Error::InvalidTransition("unassigned".into()))?;
                self.snapshot
                    .tasks
                    .get_mut(&task)
                    .unwrap()
                    .title
                    .push_str(&format!("\nRework: {instruction}"));
                self.assign(task, agent);
                self.publish(EventKind::Changed);
                Ok(task)
            }
            Command::Answer {
                interaction,
                answer,
            } => {
                let i = self
                    .snapshot
                    .interactions
                    .get(&interaction)
                    .ok_or_else(|| Error::Unknown("interaction".into()))?;
                if i.expired || i.answer.is_some() || self.snapshot.tasks[&i.task].lease != i.lease
                {
                    return Err(Error::InvalidTransition("interaction expired".into()));
                }
                if let InteractionKind::Approval { .. } = i.kind
                    && answer != "allow"
                    && answer != "deny"
                {
                    return Err(Error::InvalidArguments("answer allow or deny".into()));
                }
                let sender = self.answers.remove(&interaction).ok_or_else(|| {
                    Error::InvalidTransition("interaction no longer waiting".into())
                })?;
                sender
                    .send(answer.clone())
                    .map_err(|_| Error::InvalidTransition("interaction cancelled".into()))?;
                self.snapshot
                    .interactions
                    .get_mut(&interaction)
                    .unwrap()
                    .answer = Some(answer);
                self.publish(EventKind::Changed);
                Ok(interaction)
            }
            Command::Send {
                from,
                to,
                task,
                reply_to,
                text,
            } => {
                if !self.snapshot.agents.contains_key(&from)
                    || !self.snapshot.agents.contains_key(&to)
                    || text.trim().is_empty()
                {
                    return Err(Error::InvalidArguments(
                        "invalid mailbox target/message".into(),
                    ));
                }
                if reply_to.is_some_and(|id| {
                    !self
                        .snapshot
                        .mail
                        .iter()
                        .any(|m| m.id == id && m.from == to && m.to == from)
                }) {
                    return Err(Error::InvalidArguments("invalid reply association".into()));
                }
                let id = self.id();
                self.snapshot.mail.push(Mail {
                    id,
                    from,
                    to,
                    task,
                    reply_to,
                    text,
                });
                self.publish(EventKind::Changed);
                Ok(id)
            }
            Command::UpdateRole(role) => {
                role.validate()?;
                self.snapshot.roles.insert(role.name.clone(), role);
                self.publish(EventKind::Changed);
                Ok(0)
            }
            Command::ChangeModel { agent, model } => {
                if !self.models.contains_key(&model) {
                    return Err(Error::Unknown(model));
                }
                let a = self
                    .snapshot
                    .agents
                    .get_mut(&agent)
                    .ok_or_else(|| Error::Unknown("agent".into()))?;
                a.model = model;
                a.revision += 1;
                self.publish(EventKind::Changed);
                Ok(agent)
            }
            Command::Compress { agent } => {
                let a = self
                    .snapshot
                    .agents
                    .get(&agent)
                    .ok_or_else(|| Error::Unknown("agent".into()))?;
                if a.current.is_some() {
                    return Err(Error::InvalidTransition(
                        "compress at a model boundary".into(),
                    ));
                }
                let session = a.session;
                let source = self.snapshot.sessions[&session].clone();
                let model = self.models[&a.model].clone();
                let builder = self.builder();
                let tx = self.client.tx.clone();
                tokio::task::spawn_local(async move {
                    let result = builder
                        .compress(&source, model, CancellationToken::new())
                        .await;
                    let _ = tx
                        .send(Input::Worker(crate::runner::WorkerEvent::Summary {
                            session,
                            revision: source.context_revision,
                            result,
                        }))
                        .await;
                });
                Ok(agent)
            }
        }
    }
    fn check_agent(&self, agent: Id, task: Id) -> Result<()> {
        let a = self
            .snapshot
            .agents
            .get(&agent)
            .ok_or_else(|| Error::Unknown("agent".into()))?;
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
    fn assign(&mut self, task: Id, agent: Id) {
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
    fn cancel(&mut self, id: Id, cascade: bool) -> Result<()> {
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
            self.controls[&run].cancel.cancel();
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
    fn schedule(&mut self) {
        if self.stopping {
            return;
        }
        let agents = self.snapshot.agents.keys().copied().collect::<Vec<_>>();
        for id in agents {
            if self.controls.len() >= self.config.max_agents {
                break;
            }
            if self.snapshot.agents[&id].current.is_some() {
                continue;
            }
            let task = self.snapshot.agents[&id].queue.iter().copied().find(|id| {
                let t = &self.snapshot.tasks[id];
                matches!(t.state, TaskState::Queued | TaskState::Blocked)
                    && t.dependencies
                        .iter()
                        .all(|dep| self.snapshot.tasks[dep].state == TaskState::Completed)
            });
            let Some(task) = task else {
                continue;
            };
            // Two tasks may share a read-only tree. A writable role owns the
            // entire canonical root for its run; overlapping roots conflict.
            let root = &self.snapshot.agents[&id].workspace;
            let write = self.snapshot.roles[&self.snapshot.agents[&id].role].write;
            if self.snapshot.agents.values().any(|other| {
                other.current.is_some()
                    && (write || self.snapshot.roles[&other.role].write)
                    && (root.starts_with(&other.workspace) || other.workspace.starts_with(root))
            }) {
                continue;
            }
            self.start_run(id, task);
        }
        let completed = self
            .snapshot
            .tasks
            .values()
            .filter(|t| t.state == TaskState::Completed)
            .map(|t| t.id)
            .collect::<std::collections::BTreeSet<_>>();
        for task in self.snapshot.tasks.values_mut() {
            if task.state == TaskState::Queued
                && !task.dependencies.iter().all(|id| completed.contains(id))
            {
                task.state = TaskState::Blocked;
            }
        }
    }
    fn start_run(&mut self, agent: Id, task: Id) {
        let id = self.id();
        let a = self.snapshot.agents[&agent].clone();
        let role = self.snapshot.roles[&a.role].clone();
        let t = self.snapshot.tasks.get_mut(&task).unwrap();
        t.state = TaskState::Running;
        t.revision += 1;
        t.attempts.push(id);
        let lease = t.lease;
        let title = t.title.clone();
        let session = self.snapshot.sessions.get_mut(&a.session).unwrap();
        session.messages.push(Message::text("user", title));
        session.context_revision += 1;
        self.snapshot.agents.get_mut(&agent).unwrap().current = Some(task);
        self.snapshot
            .agents
            .get_mut(&agent)
            .unwrap()
            .queue
            .retain(|t| *t != task);
        self.snapshot.runs.insert(
            id,
            Run {
                id,
                agent,
                task,
                lease,
                state: RunState::Generating,
                prompt: role.system_prompt.clone(),
                tools: vec![],
                text: String::new(),
                error: None,
                steps: 0,
            },
        );
        let cancel = CancellationToken::new();
        self.controls.insert(
            id,
            Control {
                cancel: cancel.clone(),
                pause: false,
                handoff: None,
            },
        );
        let worker = crate::runner::Worker {
            run: id,
            agent: a,
            task,
            client: self.client.clone(),
            tools: self.tools.clone(),
            max_steps: self.config.max_steps,
            cancel,
        };
        self.publish(EventKind::Changed);
        tokio::task::spawn_local(async move {
            worker.execute().await;
        });
    }
}
