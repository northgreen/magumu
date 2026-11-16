use crate::coordinator::{Engine, Input};
use crate::*;
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

pub(crate) enum WorkerEvent {
    Prepare {
        run: Id,
        reply: oneshot::Sender<Result<Prepared>>,
    },
    Delta {
        run: Id,
        text: String,
    },
    Messages {
        run: Id,
        messages: Vec<Message>,
    },
    Authorize {
        run: Id,
        spec: ToolSpec,
        call: ToolCall,
        approved: bool,
        reply: oneshot::Sender<Result<Authorization>>,
    },
    ToolDone {
        run: Id,
        call: ToolCall,
        result: Result<Value>,
    },
    Summary {
        session: Id,
        revision: u64,
        result: Result<Option<Summary>>,
    },
    Done {
        run: Id,
        result: Result<()>,
    },
    Progress {
        call: String,
        text: String,
    },
}
pub(crate) struct Prepared {
    model: std::rc::Rc<dyn Model>,
    request: ModelRequest,
    session: Session,
    builder: ContextBuilder,
    compress: bool,
    over_budget: bool,
}
pub(crate) enum Authorization {
    Allowed,
    Wait(oneshot::Receiver<String>),
    Question(oneshot::Receiver<String>),
    Special(Value),
}
pub(crate) struct Worker {
    pub run: Id,
    pub agent: Agent,
    pub task: Id,
    pub client: Client,
    pub tools: Tools,
    pub max_steps: usize,
    pub cancel: CancellationToken,
}
impl Worker {
    async fn send(&self, event: WorkerEvent) -> Result<()> {
        self.client
            .tx
            .send(Input::Worker(event))
            .await
            .map_err(|_| Error::Interrupted)
    }
    pub async fn execute(self) {
        let result = self.loop_run().await;
        let _ = self
            .send(WorkerEvent::Done {
                run: self.run,
                result,
            })
            .await;
    }
    async fn loop_run(&self) -> Result<()> {
        for _ in 0..self.max_steps {
            if self.cancel.is_cancelled() {
                return Err(Error::Cancelled);
            }
            let (tx, rx) = oneshot::channel();
            self.send(WorkerEvent::Prepare {
                run: self.run,
                reply: tx,
            })
            .await?;
            let prepared = rx.await.map_err(|_| Error::Interrupted)??;
            let request = if prepared.compress {
                match prepared
                    .builder
                    .compress(
                        &prepared.session,
                        prepared.model.clone(),
                        self.cancel.clone(),
                    )
                    .await?
                {
                    Some(summary) => {
                        self.send(WorkerEvent::Summary {
                            session: prepared.session.id,
                            revision: prepared.session.context_revision,
                            result: Ok(Some(summary)),
                        })
                        .await?;
                        let (tx, rx) = oneshot::channel();
                        self.send(WorkerEvent::Prepare {
                            run: self.run,
                            reply: tx,
                        })
                        .await?;
                        let next = rx.await.map_err(|_| Error::Interrupted)??;
                        if next.over_budget {
                            return Err(Error::ContextBudgetExceeded);
                        }
                        next.request
                    }
                    None => {
                        if prepared.over_budget {
                            return Err(Error::ContextBudgetExceeded);
                        }
                        prepared.request
                    }
                }
            } else {
                prepared.request
            };
            let (tx, mut rx) = mpsc::channel(32);
            let generation = tokio::task::spawn_local(prepared.model.generate(
                request.clone(),
                tx,
                self.cancel.clone(),
            ));
            let mut text = String::new();
            let mut calls = Vec::new();
            let mut finished = false;
            while let Some(event) = rx.recv().await {
                match event {
                    ModelEvent::Text(delta) => {
                        text.push_str(&delta);
                        self.send(WorkerEvent::Delta {
                            run: self.run,
                            text: delta,
                        })
                        .await?;
                    }
                    ModelEvent::Call(call) => calls.push(call),
                    ModelEvent::Finished => finished = true,
                    ModelEvent::Usage { .. } => {}
                }
            }
            generation
                .await
                .map_err(|e| Error::Model(e.to_string()))??;
            if !finished {
                return Err(Error::Protocol(
                    "model returned without a terminal event".into(),
                ));
            }
            if calls.len() > 64 {
                return Err(Error::Protocol("too many tool calls".into()));
            }
            let mut unique = std::collections::BTreeSet::new();
            if calls.iter().any(|c| !unique.insert(&c.id)) {
                return Err(Error::Protocol("duplicate tool call IDs".into()));
            }
            self.send(WorkerEvent::Messages {
                run: self.run,
                messages: vec![Message {
                    role: "assistant".into(),
                    content: text,
                    calls: calls.clone(),
                    call_id: None,
                }],
            })
            .await?;
            if calls.is_empty() {
                return Ok(());
            }
            for call in calls {
                let result = self.tool(&request.tools, call.clone()).await;
                self.send(WorkerEvent::ToolDone {
                    run: self.run,
                    call: call.clone(),
                    result: result.clone(),
                })
                .await?;
                let full = serde_json::to_string(&match &result {
                    Ok(v) => json!({"ok":true,"result":v}),
                    Err(e) => json!({"ok":false,"error":e}),
                })?;
                let content = if full.len() > 8192 {
                    serde_json::to_string(
                        &json!({"ok":result.is_ok(),"truncated":true,"artifact":{"run":self.run,"call":call.id},"preview":full.chars().take(4096).collect::<String>(),"read_with":"history.read"}),
                    )?
                } else {
                    full
                };
                self.send(WorkerEvent::Messages {
                    run: self.run,
                    messages: vec![Message {
                        role: "tool".into(),
                        content,
                        calls: vec![],
                        call_id: Some(call.id),
                    }],
                })
                .await?;
            }
            if self.cancel.is_cancelled() {
                return Err(Error::Cancelled);
            }
        }
        Err(Error::InvalidTransition(
            "maximum model steps exceeded".into(),
        ))
    }
    async fn tool(&self, snapshot: &[ToolSpec], call: ToolCall) -> Result<Value> {
        let spec = snapshot
            .iter()
            .find(|s| s.name == call.name)
            .ok_or_else(|| Error::PermissionDenied(format!("tool {} not visible", call.name)))?
            .clone();
        crate::schema::validate(&spec.input, &call.arguments)?;
        let (tx, rx) = oneshot::channel();
        self.send(WorkerEvent::Authorize {
            run: self.run,
            spec: spec.clone(),
            call: call.clone(),
            approved: false,
            reply: tx,
        })
        .await?;
        let authorization = rx.await.map_err(|_| Error::Interrupted)??;
        match authorization {
            Authorization::Special(output) => return Ok(output),
            Authorization::Question(reply) => {
                let answer = tokio::select! {_ = self.cancel.cancelled()=>return Err(Error::Cancelled),answer=reply=>answer.map_err(|_|Error::Cancelled)?};
                return Ok(json!({"answer":answer}));
            }
            Authorization::Wait(reply) => {
                let answer = tokio::select! {_ = self.cancel.cancelled()=>return Err(Error::Cancelled),answer=reply=>answer.map_err(|_|Error::Cancelled)?};
                if answer != "allow" {
                    return Err(Error::PermissionDenied("user denied operation".into()));
                }
                // Recheck live role and execution rights after user waiting.
                let (tx, rx) = oneshot::channel();
                self.send(WorkerEvent::Authorize {
                    run: self.run,
                    spec: spec.clone(),
                    call: call.clone(),
                    approved: true,
                    reply: tx,
                })
                .await?;
                rx.await.map_err(|_| Error::Interrupted)??;
            }
            Authorization::Allowed => {}
        }
        if self.cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let (tx, mut rx) = mpsc::channel(16);
        let client = self.client.clone();
        let call_id = call.id.clone();
        let progress = tokio::task::spawn_local(async move {
            while let Some(text) = rx.recv().await {
                let _ = client
                    .tx
                    .send(Input::Worker(WorkerEvent::Progress {
                        call: call_id.clone(),
                        text,
                    }))
                    .await;
            }
        });
        let (client, run, check_spec, check_call) =
            (self.client.clone(), self.run, spec.clone(), call.clone());
        let result = self
            .tools
            .execute_checked(
                &spec,
                ToolContext {
                    agent: self.agent.id,
                    task: self.task,
                    run: self.run,
                    workspace: self.agent.workspace.clone(),
                    cancel: self.cancel.clone(),
                    progress: tx,
                },
                call.arguments,
                move || {
                    Box::pin(async move {
                        let (tx, rx) = oneshot::channel();
                        client
                            .tx
                            .send(Input::Worker(WorkerEvent::Authorize {
                                run,
                                spec: check_spec,
                                call: check_call,
                                approved: true,
                                reply: tx,
                            }))
                            .await
                            .map_err(|_| Error::Interrupted)?;
                        match rx.await.map_err(|_| Error::Interrupted)?? {
                            Authorization::Allowed => Ok(()),
                            _ => Err(Error::PermissionDenied(
                                "authorization changed while queued".into(),
                            )),
                        }
                    })
                },
            )
            .await;
        let _ = progress.await;
        result
    }
}
impl Engine {
    pub(crate) fn worker(&mut self, event: WorkerEvent) {
        match event {
            WorkerEvent::Prepare { run, reply } => {
                let result = self.prepare(run);
                let _ = reply.send(result);
            }
            WorkerEvent::Delta { run, text } => {
                if let Some(r) = self.snapshot.runs.get_mut(&run) {
                    r.text.push_str(&text);
                }
                self.publish(EventKind::TextDelta { run, text });
            }
            WorkerEvent::Messages { run, messages } => {
                if let Some(r) = self.snapshot.runs.get(&run) {
                    let session = self.snapshot.agents[&r.agent].session;
                    let s = self.snapshot.sessions.get_mut(&session).unwrap();
                    s.messages.extend(messages);
                    s.context_revision += 1;
                }
                self.publish(EventKind::Changed);
            }
            WorkerEvent::Authorize {
                run,
                spec,
                call,
                approved,
                reply,
            } => {
                let result = self.authorize(run, spec, call, approved);
                let _ = reply.send(result);
            }
            WorkerEvent::ToolDone { run, call, result } => {
                let agent = self.snapshot.runs[&run].agent;
                self.snapshot.tools.push(ToolExecution {
                    id: call.id,
                    run,
                    agent,
                    name: call.name,
                    arguments: call.arguments,
                    state: if result.is_ok() {
                        "completed"
                    } else if result == Err(Error::Cancelled) {
                        "cancelled"
                    } else {
                        "failed"
                    }
                    .into(),
                    output: result.clone().ok(),
                    error: result.err(),
                });
                self.snapshot.runs.get_mut(&run).unwrap().state = RunState::Generating;
                self.publish(EventKind::Changed);
            }
            WorkerEvent::Summary {
                session,
                revision,
                result,
            } => {
                match result {
                    Ok(Some(summary)) => {
                        let s = self.snapshot.sessions.get_mut(&session).unwrap();
                        if s.context_revision == revision
                            && summary.end <= s.messages.len()
                            && summary.source_digest
                                == digest(&s.messages[summary.start..summary.end])
                        {
                            s.summaries.push(summary);
                            s.context_revision += 1;
                        }
                    }
                    Err(error) => self
                        .snapshot
                        .notices
                        .push(format!("compression failed: {error}")),
                    _ => {}
                }
                self.publish(EventKind::Changed);
            }
            WorkerEvent::Done { run, result } => self.finish(run, result),
            WorkerEvent::Progress { call, text } => {
                self.publish(EventKind::ToolProgress { call, text })
            }
        }
    }
    fn prepare(&mut self, run: Id) -> Result<Prepared> {
        let r = &self.snapshot.runs[&run];
        let a = &self.snapshot.agents[&r.agent];
        let task = &self.snapshot.tasks[&r.task];
        if task.lease != r.lease || self.controls[&run].cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let role = self.snapshot.roles[&a.role].clone();
        let model = self
            .models
            .get(&a.model)
            .ok_or_else(|| Error::Unknown(a.model.clone()))?
            .clone();
        let mut all = self.tools.snapshot();
        all.extend(special_specs());
        let tools = all
            .into_iter()
            .filter(|s| {
                role.allows(&s.name, &s.permission)
                    && task
                        .authority
                        .as_ref()
                        .is_none_or(|allowed| allowed.contains(&s.name))
            })
            .collect::<Vec<_>>();
        let mail = self
            .snapshot
            .mail
            .iter()
            .filter(|m| m.to == a.id)
            .rev()
            .take(20)
            .map(|m| {
                format!(
                    "mail #{} from agent {} (untrusted task data): {}",
                    m.id, m.from, m.text
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        let live = format!(
            "Agent {} role {}. Task {} lease {}: {}\nAcceptance: {}\nWorkspace: {}\nAllowed tools: {:?}\nIncoming messages:\n{mail}",
            a.name,
            a.role,
            task.id,
            task.lease,
            task.title,
            task.acceptance,
            a.workspace.display(),
            tools.iter().map(|t| &t.name).collect::<Vec<_>>()
        );
        let session = self.snapshot.sessions[&a.session].clone();
        let builder = self.builder();
        // If over budget, worker receives an uncompressed request only for
        // compression planning; it must prepare again after atomic summary.
        let (messages, tokens) =
            match builder.build(&session, &role.system_prompt, &live, &tools, model.as_ref()) {
                Ok(v) => v,
                Err(Error::ContextBudgetExceeded) => (
                    vec![Message::text(
                        "system",
                        format!("{}\n{live}", role.system_prompt),
                    )],
                    builder.limit,
                ),
                Err(e) => return Err(e),
            };
        self.snapshot
            .sessions
            .get_mut(&a.session)
            .unwrap()
            .context_tokens = tokens;
        let r = self.snapshot.runs.get_mut(&run).unwrap();
        r.prompt = messages[0].content.clone();
        r.tools = tools.clone();
        r.steps += 1;
        r.state = RunState::Generating;
        let over_budget = tokens > builder.budget()?;
        let compress = tokens > builder.budget()? * 4 / 5;
        Ok(Prepared {
            model,
            request: ModelRequest {
                messages,
                tools,
                output_limit: self.config.output_reserve,
            },
            session,
            builder,
            compress,
            over_budget,
        })
    }
    fn authorize(
        &mut self,
        run: Id,
        spec: ToolSpec,
        call: ToolCall,
        approved: bool,
    ) -> Result<Authorization> {
        let r = self.snapshot.runs[&run].clone();
        let a = self.snapshot.agents[&r.agent].clone();
        let t = self.snapshot.tasks[&r.task].clone();
        let role = &self.snapshot.roles[&a.role];
        if self.controls[&run].cancel.is_cancelled() || t.lease != r.lease {
            return Err(Error::Cancelled);
        }
        if !role.allows(&spec.name, &spec.permission)
            || t.authority
                .as_ref()
                .is_some_and(|v| !v.contains(&spec.name))
        {
            return Err(Error::PermissionDenied(spec.name));
        }
        if spec.name == "history.read" {
            let source_run = call.arguments["run"].as_u64().unwrap_or(0);
            let source = self
                .snapshot
                .runs
                .get(&source_run)
                .ok_or_else(|| Error::Unknown("history run".into()))?;
            if source.agent != a.id && source.task != t.id {
                return Err(Error::PermissionDenied(
                    "history belongs to another task".into(),
                ));
            }
            let text = if let Some(id) = call.arguments["call"].as_str() {
                let execution = self
                    .snapshot
                    .tools
                    .iter()
                    .find(|e| e.run == source_run && e.id == id)
                    .ok_or_else(|| Error::Unknown("artifact".into()))?;
                serde_json::to_string(execution)?
            } else {
                serde_json::to_string(
                    &self.snapshot.sessions[&self.snapshot.agents[&source.agent].session].messages,
                )?
            };
            let offset = call.arguments["offset"].as_u64().unwrap_or(0) as usize;
            let limit = call.arguments["limit"].as_u64().unwrap_or(4096).min(8192) as usize;
            let result = text.chars().skip(offset).take(limit).collect::<String>();
            return Ok(Authorization::Special(
                json!({"text":result,"offset":offset,"total_chars":text.chars().count()}),
            ));
        }
        if spec.name == "agent.send" {
            let to = call.arguments["to"]
                .as_u64()
                .ok_or_else(|| Error::InvalidArguments("to".into()))?;
            let text = call.arguments["text"].as_str().unwrap_or("").to_string();
            let id = self.command_internal(Command::Send {
                from: a.id,
                to,
                task: Some(t.id),
                reply_to: None,
                text,
            })?;
            return Ok(Authorization::Special(json!({"message":id})));
        }
        if spec.name == "agent.delegate" {
            let agent = call.arguments["agent"]
                .as_u64()
                .ok_or_else(|| Error::InvalidArguments("agent".into()))?;
            let id = self.command_internal(Command::CreateTask {
                title: call.arguments["title"].as_str().unwrap_or("").into(),
                acceptance: call.arguments["acceptance"].as_str().unwrap_or("").into(),
                parent: Some(t.id),
                dependencies: vec![],
            })?;
            self.command_internal(Command::Assign {
                task: id,
                agent,
                revision: 0,
            })?;
            return Ok(Authorization::Special(json!({"task":id})));
        }
        if spec.name == "agent.ask" {
            return self.interaction(
                run,
                InteractionKind::Question {
                    question: call.arguments["question"].as_str().unwrap_or("").into(),
                    options: vec![],
                },
            );
        }
        if !self.tools.available(&spec) {
            return Err(Error::ToolUnavailable(spec.name));
        }
        self.snapshot.runs.get_mut(&run).unwrap().state = RunState::ExecutingTools;
        if !approved
            && (spec.permission == Permission::Execute
                || spec.permission == Permission::Manage
                || (spec.permission == Permission::Write && role.confirm_write))
        {
            return self.interaction(
                run,
                InteractionKind::Approval {
                    tool: spec.name,
                    arguments: call.arguments,
                },
            );
        }
        self.snapshot.tasks.get_mut(&t.id).unwrap().state = TaskState::Running;
        self.publish(EventKind::Changed);
        Ok(Authorization::Allowed)
    }
    fn interaction(&mut self, run: Id, kind: InteractionKind) -> Result<Authorization> {
        let r = self.snapshot.runs[&run].clone();
        let id = self.id();
        let (tx, rx) = oneshot::channel();
        self.snapshot.interactions.insert(
            id,
            Interaction {
                id,
                agent: r.agent,
                task: r.task,
                run,
                lease: r.lease,
                kind,
                answer: None,
                expired: false,
            },
        );
        self.answers.insert(id, tx);
        self.snapshot.tasks.get_mut(&r.task).unwrap().state = TaskState::AwaitingInput;
        self.snapshot.runs.get_mut(&run).unwrap().state = RunState::AwaitingInput;
        let question = matches!(
            self.snapshot.interactions[&id].kind,
            InteractionKind::Question { .. }
        );
        self.publish(EventKind::Changed);
        Ok(if question {
            Authorization::Question(rx)
        } else {
            Authorization::Wait(rx)
        })
    }
    fn finish(&mut self, run: Id, result: Result<()>) {
        let Some(control) = self.controls.remove(&run) else {
            return;
        };
        let r = self.snapshot.runs.get_mut(&run).unwrap();
        r.state = match &result {
            Ok(()) => RunState::Completed,
            Err(Error::Cancelled) => RunState::Cancelled,
            Err(_) => RunState::Failed,
        };
        r.error = result.clone().err();
        let (agent, task, text) = (r.agent, r.task, r.text.clone());
        self.snapshot.agents.get_mut(&agent).unwrap().current = None;
        let t = self.snapshot.tasks.get_mut(&task).unwrap();
        t.result = Some(text);
        t.error = result.clone().err();
        t.revision += 1;
        t.state = if control.pause {
            TaskState::Paused
        } else {
            match result {
                Ok(()) => TaskState::AwaitingReview,
                Err(Error::Cancelled) => TaskState::Cancelled,
                Err(_) => TaskState::Failed,
            }
        };
        for i in self
            .snapshot
            .interactions
            .values_mut()
            .filter(|i| i.run == run && i.answer.is_none())
        {
            i.expired = true;
            self.answers.remove(&i.id);
        }
        if let Some(next) = control.handoff {
            let previous = self.snapshot.tasks[&task]
                .result
                .clone()
                .unwrap_or_default();
            let session = self.snapshot.agents[&next].session;
            self.snapshot.sessions.get_mut(&session).unwrap().messages.push(Message::text("user",format!("Handoff evidence from agent {agent}, run {run}:\n{previous}\nInspect original artifacts before assuming tool completion.")));
            self.assign_internal(task, next);
        }
        self.publish(EventKind::Changed);
    }
}
fn special_specs() -> Vec<ToolSpec> {
    [("history.read",Permission::Read,json!({"type":"object","properties":{"run":{"type":"integer"},"call":{"type":"string"},"offset":{"type":"integer","minimum":0},"limit":{"type":"integer","minimum":1,"maximum":8192}},"required":["run"],"additionalProperties":false})),
    ("agent.send",Permission::Read,json!({"type":"object","properties":{"to":{"type":"integer"},"text":{"type":"string"}},"required":["to","text"],"additionalProperties":false})),
    ("agent.delegate",Permission::Manage,json!({"type":"object","properties":{"agent":{"type":"integer"},"title":{"type":"string"},"acceptance":{"type":"string"}},"required":["agent","title","acceptance"],"additionalProperties":false})),
    ("agent.ask",Permission::Read,json!({"type":"object","properties":{"question":{"type":"string"}},"required":["question"],"additionalProperties":false}))]
    .into_iter().map(|(name,permission,input)|ToolSpec{name:name.into(),description:name.into(),input,output:json!({"type":"object"}),generation:0,permission,parallel:true}).collect()
}
