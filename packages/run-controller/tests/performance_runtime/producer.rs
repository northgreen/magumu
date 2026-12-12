//! 固定本地模型与真实文件工具，均由生产受管调用路径调度。
use magumu_run_controller::*;
use serde_json::{Value, json};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::Instant;
use tokio::sync::{Notify, mpsc};
use tokio_util::sync::CancellationToken;

pub(super) const BURST: usize = 128;
pub(super) const CHUNK: &str = "runtime-业务块🙂 ";
pub(super) const FINAL: &str = "runtime-final";
pub(super) const PROOF: &str = "runtime fixture 2026\n";
pub(super) const TOOL: &str = "performance.read";

#[derive(Clone, Default)]
pub(super) struct Pressure {
    pub peak: usize,
    pub full: usize,
    pub blocked_ns: u64,
}

#[derive(Clone)]
pub(super) struct ToolObservation {
    pub task: Id,
    pub agent: Id,
    pub subject: ExecutionSubject,
    pub at: Instant,
    pub returned: Option<Instant>,
    pub cancellation: Option<Instant>,
    pub released: Option<Instant>,
    pub ready: bool,
    pub pressure: Pressure,
}

pub(super) struct RunObservation {
    pub audit: network_audit::Correlation,
    pub requests: Vec<Instant>,
    pub first_chunk: Option<Instant>,
    pub model_pressure: Pressure,
    pub tools: BTreeMap<String, ToolObservation>,
    pub paired: CancellationToken,
    pub cancel_requested: Option<Instant>,
    pub model_returned: Option<Instant>,
    pub input_messages: usize,
    pub input_bytes: usize,
}

#[derive(Clone, Default)]
pub(super) struct Shared {
    pub runs: Rc<RefCell<BTreeMap<Id, RunObservation>>>,
    pub changed: Rc<Notify>,
    pub expected_agents: usize,
    pub models_started: CancellationToken,
    pub tools_started: CancellationToken,
}

impl Shared {
    pub fn new(expected_agents: usize) -> Self {
        Self {
            expected_agents,
            ..Self::default()
        }
    }
}

fn protocol(message: &str) -> Error {
    Error::Protocol(format!("performance producer: {message}"))
}

pub(super) fn call_id(run: Id, slot: usize) -> String {
    format!("runtime-{run}-{slot}")
}

pub(super) struct FixedModel {
    pub shared: Shared,
    pub cancelled: bool,
}

impl Model for FixedModel {
    fn generate(
        &self,
        request: ModelRequest,
        events: mpsc::Sender<ModelEvent>,
        cancel: CancellationToken,
    ) -> LocalFuture<Result<()>> {
        let shared = self.shared.clone();
        let cancelled = self.cancelled;
        Box::pin(async move {
            let (run, request_index) = begin_request(&shared, &request)?;
            if request_index == 0 {
                tokio::select! {
                    _ = shared.models_started.cancelled() => {},
                    _ = cancel.cancelled() => return Err(Error::Cancelled),
                }
                burst(&shared, run, &events, &cancel).await?;
                for slot in 0..2 {
                    events
                        .send(ModelEvent::Call(ToolCall {
                            id: call_id(run, slot),
                            name: TOOL.into(),
                            arguments: json!({"call": call_id(run, slot)}),
                        }))
                        .await
                        .map_err(|_| Error::Cancelled)?;
                }
            } else {
                if cancelled || request_index != 1 {
                    return Err(protocol("unexpected continuation request"));
                }
                verify_replies(&request, run)?;
                events
                    .send(ModelEvent::Text(FINAL.into()))
                    .await
                    .map_err(|_| Error::Cancelled)?;
                events
                    .send(ModelEvent::Call(ToolCall {
                        id: call_id(run, 2),
                        name: "task_complete".into(),
                        arguments: json!({"summary": FINAL}),
                    }))
                    .await
                    .map_err(|_| Error::Cancelled)?;
            }
            events
                .send(ModelEvent::Finished)
                .await
                .map_err(|_| Error::Cancelled)?;
            if request_index == 0 {
                shared
                    .runs
                    .borrow_mut()
                    .get_mut(&run)
                    .unwrap()
                    .model_returned = Some(Instant::now());
            }
            Ok(())
        })
    }
}

fn begin_request(
    shared: &Shared,
    request: &ModelRequest,
) -> Result<(Id, usize)> {
    let admitted = Instant::now();
    let input_bytes = serde_json::to_vec(&request.messages)?.len();
    let audit = request
        .audit
        .clone()
        .ok_or_else(|| protocol("audit missing"))?;
    let run = audit.run.ok_or_else(|| protocol("Run missing"))?;
    if audit.task.is_none()
        || audit.agent.is_none()
        || audit.session.is_none()
        || audit.subject != audit.task.map(ExecutionSubject::Task)
    {
        return Err(protocol("Task/subject/Agent/Session mismatch"));
    }
    let mut runs = shared.runs.borrow_mut();
    let observed = runs.entry(run).or_insert_with(|| RunObservation {
        audit: audit.clone(),
        requests: vec![],
        first_chunk: None,
        model_pressure: Pressure::default(),
        tools: BTreeMap::new(),
        paired: CancellationToken::new(),
        cancel_requested: None,
        model_returned: None,
        input_messages: request.messages.len(),
        input_bytes,
    });
    if observed.audit.task != audit.task
        || observed.audit.agent != audit.agent
        || observed.audit.session != audit.session
    {
        return Err(protocol("continuation changed identity"));
    }
    let index = observed.requests.len();
    observed.requests.push(admitted);
    if runs.len() == shared.expected_agents {
        shared.models_started.cancel();
    }
    shared.changed.notify_one();
    Ok((run, index))
}

async fn send<T>(
    sender: &mpsc::Sender<T>,
    value: T,
    pressure: &mut Pressure,
) -> Result<()> {
    pressure.peak =
        pressure.peak.max(sender.max_capacity() - sender.capacity());
    match sender.try_reserve() {
        Ok(permit) => permit.send(value),
        Err(mpsc::error::TrySendError::Full(_)) => {
            pressure.full += 1;
            let started = Instant::now();
            sender.send(value).await.map_err(|_| Error::Cancelled)?;
            pressure.blocked_ns += started.elapsed().as_nanos() as u64;
        }
        Err(mpsc::error::TrySendError::Closed(_)) => {
            return Err(Error::Cancelled);
        }
    }
    pressure.peak =
        pressure.peak.max(sender.max_capacity() - sender.capacity());
    Ok(())
}

async fn burst(
    shared: &Shared,
    run: Id,
    events: &mpsc::Sender<ModelEvent>,
    cancel: &CancellationToken,
) -> Result<()> {
    let mut pressure = Pressure::default();
    shared.runs.borrow_mut().get_mut(&run).unwrap().first_chunk =
        Some(Instant::now());
    for _ in 0..BURST {
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        send(events, ModelEvent::Text(CHUNK.into()), &mut pressure).await?;
    }
    shared
        .runs
        .borrow_mut()
        .get_mut(&run)
        .unwrap()
        .model_pressure = pressure;
    Ok(())
}

fn verify_replies(request: &ModelRequest, run: Id) -> Result<()> {
    for slot in 0..2 {
        let id = call_id(run, slot);
        let replies: Vec<_> = request
            .messages
            .iter()
            .filter(|message| {
                message.role == "tool"
                    && message.run == Some(run)
                    && message.call_id.as_deref() == Some(id.as_str())
            })
            .collect();
        if replies.len() != 1 {
            return Err(protocol("one exact result per Run/callID required"));
        }
        let value: Value = serde_json::from_str(&replies[0].content)?;
        if value["ok"] != true
            || value["result"]["text"] != PROOF
            || value["result"]["call"] != id
        {
            return Err(protocol(
                "continuation contains incorrect tool output",
            ));
        }
    }
    Ok(())
}

pub(super) struct FileTool {
    pub shared: Shared,
    pub cancelled: bool,
    pub parallel: bool,
}

impl Tool for FileTool {
    fn execute(
        &self,
        context: ToolContext,
        args: Value,
    ) -> LocalFuture<Result<Value>> {
        let shared = self.shared.clone();
        let cancelled = self.cancelled;
        let parallel = self.parallel;
        Box::pin(async move {
            let id = args["call"]
                .as_str()
                .ok_or_else(|| protocol("callID missing"))?
                .to_owned();
            let paired = enter_tool(&shared, &context, &id)?;
            tokio::select! {
                _ = shared.tools_started.cancelled() => {},
                _ = context.cancel.cancelled() => return Err(Error::Cancelled),
            }
            if parallel {
                tokio::select! {
                    _ = paired.cancelled() => {},
                    _ = context.cancel.cancelled() => {
                        return Err(Error::Cancelled);
                    }
                }
            }
            let mut pressure = Pressure::default();
            for index in 0..BURST {
                send(
                    &context.progress,
                    format!("{id}:progress:{index}"),
                    &mut pressure,
                )
                .await?;
            }
            let text =
                tokio::fs::read_to_string(context.workspace.join("proof.txt"))
                    .await
                    .map_err(|e| Error::Io(e.to_string()))?;
            if text != PROOF {
                return Err(protocol("file read differs from fixture"));
            }
            shared
                .runs
                .borrow_mut()
                .get_mut(&context.run)
                .unwrap()
                .tools
                .get_mut(&id)
                .unwrap()
                .ready = true;
            shared.changed.notify_one();
            let result = if cancelled {
                context.cancel.cancelled().await;
                shared
                    .runs
                    .borrow_mut()
                    .get_mut(&context.run)
                    .unwrap()
                    .tools
                    .get_mut(&id)
                    .unwrap()
                    .cancellation = Some(Instant::now());
                // 收到取消即释放读取缓冲，不等待整批控制器。
                drop(text);
                shared
                    .runs
                    .borrow_mut()
                    .get_mut(&context.run)
                    .unwrap()
                    .tools
                    .get_mut(&id)
                    .unwrap()
                    .released = Some(Instant::now());
                Err(Error::Cancelled)
            } else {
                Ok(json!({"call": id, "text": text}))
            };
            let mut runs = shared.runs.borrow_mut();
            let record = runs
                .get_mut(&context.run)
                .unwrap()
                .tools
                .get_mut(&id)
                .unwrap();
            record.pressure = pressure;
            record.returned = Some(Instant::now());
            shared.changed.notify_one();
            result
        })
    }
}

fn enter_tool(
    shared: &Shared,
    context: &ToolContext,
    id: &str,
) -> Result<CancellationToken> {
    let mut runs = shared.runs.borrow_mut();
    let run = runs
        .get_mut(&context.run)
        .ok_or_else(|| protocol("tool has unknown Run"))?;
    if run.audit.agent != Some(context.agent)
        || run.audit.task != Some(context.task)
        || run.audit.subject != Some(context.subject)
        || !(0..2).any(|slot| id == call_id(context.run, slot))
        || run.tools.contains_key(id)
    {
        return Err(protocol("tool Run/Task/subject/Agent/callID mismatch"));
    }
    run.tools.insert(
        id.into(),
        ToolObservation {
            task: context.task,
            agent: context.agent,
            subject: context.subject,
            at: Instant::now(),
            returned: None,
            cancellation: None,
            released: None,
            ready: false,
            pressure: Pressure::default(),
        },
    );
    if run.tools.len() == 2 {
        run.paired.cancel();
    }
    let paired = run.paired.clone();
    if runs.len() == shared.expected_agents
        && runs.values().all(|run| !run.tools.is_empty())
    {
        shared.tools_started.cancel();
    }
    shared.changed.notify_one();
    Ok(paired)
}
