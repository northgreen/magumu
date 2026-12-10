use magumu_run_controller::*;
use proptest::prelude::*;
use serde_json::json;
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, VecDeque},
    rc::Rc,
    time::Duration,
};
use tokio::sync::{Notify, mpsc};

#[test]
fn builtin_patch_and_process_allow_parallel_without_changing_permissions() {
    let directory = tempfile::tempdir().unwrap();
    let tools = Tools::default();
    let _registrations = tools
        .builtins_with_attachments(AttachmentStore::new(
            directory.path().join("attachments"),
        ))
        .unwrap();
    let snapshot = tools.snapshot();
    for (name, permission) in [
        ("fs.patch", Permission::Write),
        ("process.exec", Permission::Execute),
    ] {
        let spec = snapshot.iter().find(|spec| spec.name == name).unwrap();
        assert!(spec.parallel, "{name}应允许批次并行");
        assert_eq!(spec.permission, permission);
    }
}

struct Rendezvous(Rc<Cell<usize>>, Rc<tokio::sync::Notify>);
impl Tool for Rendezvous {
    fn execute(
        &self,
        _: ToolContext,
        _: serde_json::Value,
    ) -> LocalFuture<Result<serde_json::Value>> {
        let (n, notify) = (self.0.clone(), self.1.clone());
        Box::pin(async move {
            n.set(n.get() + 1);
            if n.get() == 2 {
                notify.notify_waiters();
            } else {
                notify.notified().await;
            }
            Ok(json!({"ok":true}))
        })
    }
}
#[tokio::test]
async fn readonly_parallel_tools_overlap_and_finish_with_paired_results() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let tools = Tools::default();
            let n = Rc::new(Cell::new(0));
            let notify = Rc::new(tokio::sync::Notify::new());
            let _registration = tools
                .register(
                    ToolSpec {
                        default_policy: None,
                        name: "test.parallel".into(),
                        description: "rendezvous".into(),
                        input: json!({"type":"object"}),
                        output: json!({"type":"object"}),
                        permission: Permission::Read,
                        parallel: true,
                        generation: 0,
                    },
                    Rendezvous(n.clone(), notify),
                )
                .unwrap();
            let mut config = AgentSettings::demo();
            config.roles[1].tools.push("test.parallel".into());
            let model = ScriptedModel(RefCell::new(VecDeque::from([
                Ok(vec![
                    ModelEvent::Call(ToolCall {
                        id: "a".into(),
                        name: "test.parallel".into(),
                        arguments: json!({}),
                    }),
                    ModelEvent::Call(ToolCall {
                        id: "b".into(),
                        name: "test.parallel".into(),
                        arguments: json!({}),
                    }),
                    ModelEvent::Finished,
                ]),
                Ok(vec![
                    ModelEvent::Text("parallel tools completed".into()),
                    ModelEvent::Finished,
                ]),
            ])));
            let client = start(
                config,
                BTreeMap::from([(
                    "test".into(),
                    Rc::new(model) as Rc<dyn Model>,
                )]),
                tools,
                Journal::memory(),
                Snapshot::default(),
            )
            .unwrap()
            .client;
            let dir = tempfile::tempdir().unwrap();
            let a = client
                .command(Command::CreateAgent {
                    name: "r".into(),
                    role: "reviewer".into(),
                    model: "test".into(),
                    workspace: dir.path().into(),
                })
                .await
                .unwrap();
            let t = client
                .command(Command::SendMessage {
                    agent: a,
                    text: "parallel".into(),
                    blocks: vec![],
                })
                .await
                .unwrap();
            tokio::time::timeout(Duration::from_secs(3), async {
                let mut events = client.subscribe();
                loop {
                    let s = client.snapshot().await.unwrap();
                    if s.turns[&t].execution.state == TaskState::Completed {
                        assert_eq!(s.tools.len(), 2);
                        assert!(s.tools.iter().all(|t| t.state == "completed"));
                        break;
                    }
                    let _ = events.recv().await;
                }
            })
            .await
            .unwrap();
            assert_eq!(n.get(), 2);
            client.shutdown().await.unwrap();
        })
        .await;
}

/// 每个调用独立握手，允许按任意顺序结束或延迟取消后的资源排空。
#[derive(Clone)]
struct BatchBarrier {
    started: mpsc::UnboundedSender<usize>,
    finished: mpsc::UnboundedSender<usize>,
    cancelled: mpsc::UnboundedSender<usize>,
    gates: Rc<Vec<Notify>>,
    done: Rc<RefCell<Vec<usize>>>,
    wait_for_cancel: bool,
}

impl Tool for BatchBarrier {
    fn execute(
        &self,
        context: ToolContext,
        arguments: serde_json::Value,
    ) -> LocalFuture<Result<serde_json::Value>> {
        let barrier = self.clone();
        let index = arguments["index"].as_u64().unwrap() as usize;
        Box::pin(async move {
            barrier.started.send(index).unwrap();
            if barrier.wait_for_cancel {
                context.cancel.cancelled().await;
                barrier.cancelled.send(index).unwrap();
            }
            barrier.gates[index].notified().await;
            barrier.done.borrow_mut().push(index);
            barrier.finished.send(index).unwrap();
            if barrier.wait_for_cancel {
                return Err(Error::Cancelled);
            }
            Ok(json!({"index": index}))
        })
    }
}

struct ObservedModel {
    script: ScriptedModel,
    requests: Rc<RefCell<Vec<ModelRequest>>>,
    done: Rc<RefCell<Vec<usize>>>,
    expected_done: usize,
}

impl Model for ObservedModel {
    fn generate(
        &self,
        request: ModelRequest,
        events: mpsc::Sender<ModelEvent>,
        cancel: tokio_util::sync::CancellationToken,
    ) -> LocalFuture<Result<()>> {
        if !self.requests.borrow().is_empty() {
            assert_eq!(
                self.done.borrow().len(),
                self.expected_done,
                "next ModelRequest arrived before the batch drained",
            );
        }
        self.requests.borrow_mut().push(request.clone());
        self.script.generate(request, events, cancel)
    }
}

struct BatchFixture {
    client: Client,
    agent: Id,
    turn: Id,
    calls: Vec<ToolCall>,
    started: mpsc::UnboundedReceiver<usize>,
    finished: mpsc::UnboundedReceiver<usize>,
    cancelled: mpsc::UnboundedReceiver<usize>,
    gates: Rc<Vec<Notify>>,
    done: Rc<RefCell<Vec<usize>>>,
    requests: Rc<RefCell<Vec<ModelRequest>>>,
    _registrations: Vec<Registration>,
    _root: tempfile::TempDir,
}

fn batch_spec(name: &str, parallel: bool) -> ToolSpec {
    ToolSpec {
        default_policy: None,
        name: name.into(),
        description: "side-effect-free managed batch barrier".into(),
        input: json!({
            "type": "object",
            "properties": {"index": {"type": "integer"}},
            "required": ["index"],
            "additionalProperties": false,
        }),
        output: json!({"type": "object"}),
        permission: Permission::Manage,
        parallel,
        generation: 0,
    }
}

fn batch_calls(size: usize) -> Vec<ToolCall> {
    (0..size)
        .map(|index| ToolCall {
            id: format!("batch-{index}"),
            name: "test.batch".into(),
            arguments: json!({"index": index}),
        })
        .collect()
}

async fn batch_fixture(
    calls: Vec<ToolCall>,
    size: usize,
    sequential: bool,
    wait_for_cancel: bool,
) -> BatchFixture {
    batch_fixture_for_subject(calls, size, sequential, wait_for_cancel, false)
        .await
}

async fn batch_fixture_for_subject(
    calls: Vec<ToolCall>,
    size: usize,
    sequential: bool,
    wait_for_cancel: bool,
    explicit_task: bool,
) -> BatchFixture {
    let tools = Tools::default();
    let (started_tx, started) = mpsc::unbounded_channel();
    let (finished_tx, finished) = mpsc::unbounded_channel();
    let (cancelled_tx, cancelled) = mpsc::unbounded_channel();
    let gates = Rc::new((0..size).map(|_| Notify::new()).collect::<Vec<_>>());
    let done = Rc::new(RefCell::new(Vec::new()));
    let barrier = BatchBarrier {
        started: started_tx,
        finished: finished_tx,
        cancelled: cancelled_tx,
        gates: gates.clone(),
        done: done.clone(),
        wait_for_cancel,
    };
    let mut registrations = tools.builtins().unwrap();
    for (name, parallel) in [("test.batch", true), ("test.serial", false)] {
        registrations.push(
            tools
                .register(batch_spec(name, parallel), barrier.clone())
                .unwrap(),
        );
    }
    let mut config = AgentSettings::demo();
    config.context_limit = 1_000_000;
    if sequential {
        config.tool_execution = ToolExecutionMode::Sequential;
    }
    let role = &mut config.roles[0];
    role.manage = true;
    role.tools
        .extend(["test.batch".into(), "test.serial".into()]);
    let role_name = role.name.clone();
    let requests = Rc::new(RefCell::new(Vec::new()));
    let mut first = calls
        .iter()
        .cloned()
        .map(ModelEvent::Call)
        .collect::<Vec<_>>();
    first.push(ModelEvent::Finished);
    let model = ObservedModel {
        script: ScriptedModel(RefCell::new(VecDeque::from([
            Ok(first),
            if explicit_task {
                Err(Error::Cancelled)
            } else {
                Ok(vec![
                    ModelEvent::Text("batch drained".into()),
                    ModelEvent::Finished,
                ])
            },
        ]))),
        requests: requests.clone(),
        done: done.clone(),
        expected_done: size,
    };
    let client = start(
        config,
        BTreeMap::from([("test".into(), Rc::new(model) as Rc<dyn Model>)]),
        tools,
        Journal::memory(),
        Snapshot::default(),
    )
    .unwrap()
    .client;
    let root = tempfile::tempdir().unwrap();
    let agent = client
        .command(Command::CreateAgent {
            name: "batch".into(),
            role: role_name,
            model: "test".into(),
            workspace: root.path().into(),
        })
        .await
        .unwrap();
    client
        .command(Command::SetYolo {
            scope: ApprovalScope::Workspace,
            enabled: true,
        })
        .await
        .unwrap();
    let turn = if explicit_task {
        let task = client
            .command(Command::CreateTask {
                title: "exercise the accepted batch".into(),
                acceptance: "preserve every typed result".into(),
                parent: None,
                dependencies: vec![],
            })
            .await
            .unwrap();
        let revision = client.snapshot().await.unwrap().tasks[&task].revision;
        client
            .command(Command::AssignTask {
                task,
                agent,
                revision,
            })
            .await
            .unwrap();
        let revision = client.snapshot().await.unwrap().tasks[&task].revision;
        client
            .command(Command::StartAssignedTask { task, revision })
            .await
            .unwrap();
        task
    } else {
        client
            .command(Command::SendMessage {
                agent,
                text: "exercise the accepted batch".into(),
                blocks: vec![],
            })
            .await
            .unwrap()
    };
    BatchFixture {
        client,
        agent,
        turn,
        calls,
        started,
        finished,
        cancelled,
        gates,
        done,
        requests,
        _registrations: registrations,
        _root: root,
    }
}

async fn wait_for_turn(fixture: &BatchFixture, state: TaskState) -> Snapshot {
    let mut events = fixture.client.subscribe();
    loop {
        let snapshot = fixture.client.snapshot().await.unwrap();
        if snapshot.execution(fixture.turn).unwrap().state == state {
            return snapshot;
        }
        assert!(
            !snapshot.execution(fixture.turn).unwrap().state.terminal(),
            "unexpected terminal state: {:?}",
            snapshot.execution(fixture.turn).unwrap(),
        );
        let _ = events.recv().await;
    }
}

fn assert_paired(calls: &[ToolCall], messages: &[Message]) {
    let recorded = messages
        .iter()
        .flat_map(|message| &message.calls)
        .collect::<Vec<_>>();
    assert_eq!(recorded, calls.iter().collect::<Vec<_>>());
    let results = messages
        .iter()
        .filter(|message| message.role == "tool")
        .collect::<Vec<_>>();
    assert_eq!(results.len(), calls.len());
    for (call, result) in calls.iter().zip(results) {
        assert_eq!(result.call_id.as_deref(), Some(call.id.as_str()));
    }
}

fn assert_completed_batch(fixture: &BatchFixture, snapshot: &Snapshot) {
    let requests = fixture.requests.borrow();
    assert_eq!(requests.len(), 2);
    assert_paired(&fixture.calls, &requests[1].messages);
    assert_eq!(snapshot.tools.len(), fixture.calls.len());
    for call in &fixture.calls {
        let records = snapshot.tools.iter().filter(|tool| tool.id == call.id);
        assert_eq!(records.count(), 1, "one audit record per call ID");
    }
    let session = snapshot.agents[&fixture.agent].session;
    assert_paired(&fixture.calls, &snapshot.sessions[&session].messages);
}

/// 等待 Actor 处理返回观测，其他 gate 保持关闭以固定批次屏障。
async fn wait_for_returned(fixture: &BatchFixture, index: usize) -> u64 {
    let mut events = fixture.client.subscribe();
    let call = format!("batch-{index}");
    loop {
        let snapshot = fixture.client.snapshot().await.unwrap();
        if let Some(tool) = snapshot
            .tools
            .iter()
            .find(|tool| tool.id == call && tool.state == "awaiting_batch")
        {
            assert_eq!(tool.output, None);
            assert_eq!(tool.error, None);
            assert_eq!(fixture.requests.borrow().len(), 1);
            return tool.finished_ms.expect("returned tool has a finish time");
        }
        let _ = events.recv().await;
    }
}

fn assert_frozen_finishes(
    snapshot: &Snapshot,
    finishes: &BTreeMap<usize, u64>,
) {
    for (index, finished_ms) in finishes {
        let id = format!("batch-{index}");
        let tool = snapshot.tools.iter().find(|tool| tool.id == id).unwrap();
        assert_eq!(tool.finished_ms, Some(*finished_ms));
    }
}

fn local_batch(future: impl std::future::Future<Output = ()>) {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(tokio::task::LocalSet::new().run_until(async {
            tokio::time::timeout(Duration::from_secs(10), future)
                .await
                .expect("batch handshake timed out");
        }));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(12))]
    #[test]
    fn managed_parallel_batches_exceed_four_and_preserve_call_order(
        size in 5usize..9,
        reverse in any::<bool>(),
        unknown in any::<bool>(),
        invalid in any::<bool>(),
    ) {
        local_batch(parallel_batch(size, reverse, unknown, invalid));
    }
}

async fn parallel_batch(
    size: usize,
    reverse: bool,
    unknown: bool,
    invalid: bool,
) {
    let mut calls = batch_calls(size);
    if unknown {
        calls.insert(
            size / 2,
            ToolCall {
                id: "unknown".into(),
                name: "test.unregistered".into(),
                arguments: json!({}),
            },
        );
    }
    if invalid {
        calls.insert(
            0,
            ToolCall {
                id: "invalid".into(),
                name: "test.batch".into(),
                arguments: json!({"index": "invalid"}),
            },
        );
    }
    let mut fixture = batch_fixture(calls, size, false, false).await;
    let mut started = Vec::new();
    for _ in 0..size {
        started.push(fixture.started.recv().await.unwrap());
    }
    started.sort_unstable();
    assert_eq!(started, (0..size).collect::<Vec<_>>());
    assert!(fixture.done.borrow().is_empty());
    let order = if reverse {
        (0..size).rev().collect::<Vec<_>>()
    } else {
        (0..size).collect::<Vec<_>>()
    };
    let mut finishes = BTreeMap::new();
    for (position, &index) in order.iter().enumerate() {
        assert_eq!(fixture.requests.borrow().len(), 1);
        fixture.gates[index].notify_one();
        assert_eq!(fixture.finished.recv().await, Some(index));
        if position + 1 < size {
            finishes.insert(index, wait_for_returned(&fixture, index).await);
        }
    }
    let snapshot = wait_for_turn(&fixture, TaskState::Completed).await;
    assert_eq!(*fixture.done.borrow(), order);
    assert_completed_batch(&fixture, &snapshot);
    assert_frozen_finishes(&snapshot, &finishes);
    for tool in &snapshot.tools {
        if tool.id == "unknown" {
            assert!(matches!(tool.error, Some(Error::PermissionRejected(_))));
        } else if tool.id == "invalid" {
            assert!(matches!(tool.error, Some(Error::InvalidArguments(_))));
        } else {
            assert_eq!(tool.state, "completed");
            assert_eq!(tool.error, None);
            assert_eq!(tool.output, Some(tool.arguments.clone()));
        }
    }
    fixture.client.shutdown().await.unwrap();
}

#[test]
fn returned_tool_keeps_its_finish_time_while_the_batch_waits() {
    local_batch(async {
        let mut fixture = batch_fixture(batch_calls(2), 2, false, false).await;
        for _ in 0..2 {
            fixture.started.recv().await.unwrap();
        }
        fixture.gates[0].notify_one();
        assert_eq!(fixture.finished.recv().await, Some(0));
        let finished_ms = wait_for_returned(&fixture, 0).await;

        // 复现快工具返回后，同批工具仍等待资源确认的时间差。
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert_eq!(wait_for_returned(&fixture, 0).await, finished_ms);
        fixture.gates[1].notify_one();
        assert_eq!(fixture.finished.recv().await, Some(1));
        let snapshot = wait_for_turn(&fixture, TaskState::Completed).await;
        assert_frozen_finishes(&snapshot, &BTreeMap::from([(0, finished_ms)]));
        let slow = snapshot.tools.iter().find(|tool| tool.id == "batch-1");
        assert!(slow.unwrap().finished_ms.unwrap() > finished_ms);
        assert_completed_batch(&fixture, &snapshot);
        fixture.client.shutdown().await.unwrap();
    });
}

#[test]
fn special_tool_records_its_return_before_a_slow_sibling_finishes() {
    local_batch(async {
        let mut calls = batch_calls(1);
        calls.push(ToolCall {
            id: "batch-1".into(),
            name: "tools.list".into(),
            arguments: json!({}),
        });
        let mut fixture = batch_fixture(calls, 1, false, false).await;
        assert_eq!(fixture.started.recv().await, Some(0));
        let finished_ms = wait_for_returned(&fixture, 1).await;
        fixture.gates[0].notify_one();
        assert_eq!(fixture.finished.recv().await, Some(0));
        let snapshot = wait_for_turn(&fixture, TaskState::Completed).await;
        assert_frozen_finishes(&snapshot, &BTreeMap::from([(1, finished_ms)]));
        assert_completed_batch(&fixture, &snapshot);
        fixture.client.shutdown().await.unwrap();
    });
}

#[test]
fn either_global_sequential_or_one_serial_spec_serializes_the_whole_batch() {
    for sequential in [false, true] {
        local_batch(serial_batch(6, sequential, 5));
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(12))]
    #[test]
    fn serial_batch_admission_follows_execution_order(
        size in 2usize..9,
        sequential in any::<bool>(),
        serial_index in 0usize..9,
    ) {
        local_batch(serial_batch(size, sequential, serial_index % size));
    }
}

async fn serial_batch(size: usize, sequential: bool, serial_index: usize) {
    let mut calls = batch_calls(size);
    if !sequential {
        calls[serial_index].name = "test.serial".into();
    }
    let mut fixture = batch_fixture(calls, size, sequential, false).await;
    let mut finishes = BTreeMap::new();
    for index in 0..size {
        assert_eq!(fixture.started.recv().await, Some(index));
        assert_eq!(fixture.done.borrow().len(), index);
        // Actor 往返为调度器提供运行机会，检查仍阻塞于当前调用。
        let snapshot = fixture.client.snapshot().await.unwrap();
        assert_eq!(fixture.requests.borrow().len(), 1);
        assert!(fixture.started.try_recv().is_err());
        assert!(snapshot.tools.iter().all(|tool| {
            tool.arguments["index"].as_u64().unwrap() <= index as u64
        }));
        fixture.gates[index].notify_one();
        assert_eq!(fixture.finished.recv().await, Some(index));
        if index + 1 < size {
            finishes.insert(index, wait_for_returned(&fixture, index).await);
        }
    }
    let snapshot = wait_for_turn(&fixture, TaskState::Completed).await;
    assert_completed_batch(&fixture, &snapshot);
    assert_frozen_finishes(&snapshot, &finishes);
    assert!(snapshot.tools.iter().all(|tool| tool.error.is_none()));
    fixture.client.shutdown().await.unwrap();
}

#[test]
fn client_cancel_pairs_every_accepted_call_and_waits_for_real_tool_drain() {
    local_batch(async {
        let size = 6;
        let mut fixture =
            batch_fixture(batch_calls(size), size, false, true).await;
        for _ in 0..size {
            fixture.started.recv().await.unwrap();
        }
        fixture
            .client
            .command(Command::CancelCurrent {
                agent: fixture.agent,
            })
            .await
            .unwrap();
        let mut cancelled = Vec::new();
        for _ in 0..size {
            cancelled.push(fixture.cancelled.recv().await.unwrap());
        }
        cancelled.sort_unstable();
        assert_eq!(cancelled, (0..size).collect::<Vec<_>>());
        let mut finishes = BTreeMap::new();
        for index in (0..size).rev() {
            let snapshot = fixture.client.snapshot().await.unwrap();
            assert!(!snapshot.turns[&fixture.turn].execution.state.terminal());
            assert_eq!(fixture.requests.borrow().len(), 1);
            fixture.gates[index].notify_one();
            assert_eq!(fixture.finished.recv().await, Some(index));
            if index > 0 {
                finishes
                    .insert(index, wait_for_returned(&fixture, index).await);
            }
        }
        let snapshot = wait_for_turn(&fixture, TaskState::Cancelled).await;
        assert_frozen_finishes(&snapshot, &finishes);
        assert_eq!(fixture.done.borrow().len(), size);
        assert_eq!(fixture.requests.borrow().len(), 1);
        let session = snapshot.turns[&fixture.turn].session;
        assert_paired(&fixture.calls, &snapshot.sessions[&session].messages);
        assert_eq!(snapshot.tools.len(), size);
        for call in &fixture.calls {
            let matching = snapshot
                .tools
                .iter()
                .filter(|tool| tool.id == call.id)
                .collect::<Vec<_>>();
            assert_eq!(matching.len(), 1);
            assert_eq!(matching[0].error, Some(Error::Cancelled));
        }
        fixture.client.shutdown().await.unwrap();
    });
}

#[test]
fn tool_spec_defaults_to_parallel_and_preserves_explicit_false() {
    let mut value =
        serde_json::to_value(batch_spec("test.default", true)).unwrap();
    value.as_object_mut().unwrap().remove("parallel");
    let implicit: ToolSpec = serde_json::from_value(value.clone()).unwrap();
    assert!(implicit.parallel);
    value["parallel"] = json!(false);
    let explicit: ToolSpec = serde_json::from_value(value).unwrap();
    assert!(!explicit.parallel);
    let roundtrip: ToolSpec =
        serde_json::from_value(serde_json::to_value(explicit).unwrap())
            .unwrap();
    assert!(!roundtrip.parallel);
}

#[test]
fn mixed_task_complete_keeps_its_typed_rejection_and_other_results() {
    local_batch(mixed_completion_batch(5, 2, true));
}

#[test]
fn conversation_mixed_task_complete_preserves_hard_boundary() {
    local_batch(mixed_completion_batch(5, 2, false));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(8))]
    #[test]
    fn mixed_completion_rejection_respects_execution_subject(
        size in 2usize..7,
        position in 0usize..7,
        explicit_task in any::<bool>(),
    ) {
        local_batch(mixed_completion_batch(size, position % (size + 1), explicit_task));
    }
}

async fn mixed_completion_batch(
    size: usize,
    position: usize,
    explicit_task: bool,
) {
    let mut calls = batch_calls(size);
    calls.insert(
        position,
        ToolCall {
            id: "mixed-completion".into(),
            name: "task_complete".into(),
            arguments: json!({"summary": "must remain a mixed-batch error"}),
        },
    );
    let mut fixture =
        batch_fixture_for_subject(calls, size, false, false, explicit_task)
            .await;
    if explicit_task {
        // Task 的退出工具声明 serial，整批业务准入须逐项进行。
        for index in 0..size {
            assert_eq!(fixture.started.recv().await, Some(index));
            fixture.gates[index].notify_one();
            assert_eq!(fixture.finished.recv().await, Some(index));
        }
    } else {
        for _ in 0..size {
            fixture.started.recv().await.unwrap();
        }
        for index in (0..size).rev() {
            fixture.gates[index].notify_one();
            assert_eq!(fixture.finished.recv().await, Some(index));
        }
    }
    // 下一模型请求主动取消，仅检验已排空批次，避免额外退出调用。
    let state = if explicit_task {
        TaskState::Cancelled
    } else {
        TaskState::Completed
    };
    let snapshot = wait_for_turn(&fixture, state).await;
    assert_completed_batch(&fixture, &snapshot);
    let completion = snapshot
        .tools
        .iter()
        .find(|tool| tool.id == "mixed-completion")
        .unwrap();
    let expected = if explicit_task {
        Error::TaskCompletionRejected(TaskCompletionRejection::MixedBatch)
    } else {
        Error::PermissionRejected(permission::PermissionDenied {
            kind: permission::DenialKind::HardBoundary,
            revision: 0,
            rule: None,
            source: permission::DenialSource::Hard,
        })
    };
    assert_eq!(completion.error, Some(expected.clone()));
    assert_eq!(snapshot.tasks.contains_key(&fixture.turn), explicit_task);
    let message = snapshot
        .sessions
        .values()
        .flat_map(|session| &session.messages)
        .find(|message| message.call_id.as_deref() == Some("mixed-completion"))
        .unwrap();
    let body: serde_json::Value = serde_json::from_str(&message.content)
        .unwrap_or_else(|error| panic!("{error}: {}", message.content));
    assert_eq!(body["ok"], false);
    let error: Error = serde_json::from_value(body["error"].clone()).unwrap();
    assert_eq!(error, expected);
    fixture.client.shutdown().await.unwrap();
}
