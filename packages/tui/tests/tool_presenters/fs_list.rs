#[path = "../../../test-support/tool_provider.rs"]
mod tool_provider;

use composition_compat::{Definition, Loader};
use composition_core::View;
use composition_host::Application;
use magumu_run_controller::{
    AgentSettings, Journal, Model, ScriptedModel, ToolContext, Tools,
    start_in_application,
};
use magumu_session_api::{
    Client, Command, Error, ExecutionSubject, Id, LocalFuture, Message,
    ModelEvent, ModelRequest, Result, RunState, Snapshot, TaskState, ToolCall,
    ToolSpec,
};
use magumu_tui::{
    Bindings,
    components::{DesktopSession, InputAction, tool_presenters},
};
use serde_json::{Value, json};
use std::{
    cell::RefCell, collections::VecDeque, path::Path, rc::Rc, time::Duration,
};
use tokio::sync::{Notify, mpsc};
use tokio_util::sync::CancellationToken;

const TOOL: &str = "fs.list";
const CALL: &str = "list-once";
const ORIGINAL: &str = "recorded-entry.txt";
const REPLACEMENT: &str = "live-entry.txt";
const CUSTOM: &str = "READABLE_DETAIL_42";

#[tokio::test]
async fn fs_list_drains_after_receipt_retirement_and_presents_historical_result()
 {
    tokio::task::LocalSet::new()
        .run_until(async {
            tokio::time::timeout(Duration::from_secs(20), exercise())
                .await
                .expect(
                    "fs.list retirement and historical rendering must finish",
                );
        })
        .await;
}

async fn exercise() {
    let workspace = tempfile::tempdir().unwrap();
    let listing = workspace.path().join("listing");
    std::fs::create_dir(&listing).unwrap();
    std::fs::write(listing.join(ORIGINAL), []).unwrap();
    let journal_path = workspace.path().join("tools.jsonl");
    let (journal, restored) = Journal::open(&journal_path).unwrap();
    let app = Application::new();
    app.start().await.unwrap();
    let entered = Rc::new(Notify::new());
    let release = Rc::new(Notify::new());
    let attachments = tool_provider::install_with_result_gate(
        &app,
        workspace.path(),
        entered.clone(),
        release.clone(),
    )
    .await;
    let tools = Tools::in_application(app.clone());
    let mut registrations =
        tools.builtins_with_attachments(attachments).unwrap();
    let spec = tools
        .snapshot()
        .into_iter()
        .find(|spec| spec.name == TOOL)
        .unwrap();
    let receipt = registrations.remove(
        registrations
            .iter()
            .position(|receipt| receipt.generation() == spec.generation)
            .unwrap(),
    );
    let model = Rc::new(RecordingModel::new());
    let models = [("offline".into(), model.clone() as Rc<dyn Model>)].into();
    let client = start_in_application(
        app.clone(),
        AgentSettings::demo(),
        models,
        tools.clone(),
        journal,
        restored,
    )
    .unwrap()
    .client;
    let agent = client
        .command(Command::CreateAgent {
            name: "fs-list-presenter".into(),
            role: "implementer".into(),
            model: "offline".into(),
            workspace: workspace.path().into(),
        })
        .await
        .unwrap();
    let desktop = DesktopSession::mount(&client, Bindings::default())
        .await
        .unwrap();
    let binding = tool_presenters::bindings::interface(&spec);
    let presenter = tokio::time::timeout(
        Duration::from_secs(5),
        mount_presenter(&app, binding, spec.generation),
    )
    .await
    .expect("fs.list presenter must mount");
    let service = app
        .provider(
            &magumu_session_api::components::tool::contract(&spec)
                .interface
                .key(),
        )
        .await
        .unwrap()
        .expect("fs.list must have a live execution service");

    let turn = client
        .command(Command::SendMessage {
            agent,
            text: "List the test directory".into(),
            blocks: vec![],
        })
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), entered.notified())
        .await
        .expect("real fs.list must reach the gate before returning");
    let pending = client.snapshot().await.unwrap();
    let [accepted] = pending.tools.as_slice() else {
        panic!(
            "expected one accepted fs.list execution: {:?}",
            pending.tools
        );
    };
    assert_eq!(accepted.id, CALL);
    assert!(accepted.finished_ms.is_none());
    assert_eq!(accepted.output, None);
    let run = accepted.run;
    tokio::time::timeout(
        Duration::from_secs(5),
        refresh(&desktop, pending, "TOOL fs.list"),
    )
    .await
    .expect("pending tool must render while its result is held");
    open_details(&desktop, run).await;
    let custom = tokio::time::timeout(
        Duration::from_secs(5),
        refresh(&desktop, client.snapshot().await.unwrap(), CUSTOM),
    )
    .await
    .expect("pending tool detail must render");
    assert!(custom.contains(CUSTOM), "{custom}");
    desktop
        .dispatch(InputAction::Key(crossterm::event::KeyCode::Esc.into()))
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), app.retire(presenter))
        .await
        .expect("presenter retirement must not wait for the tool")
        .unwrap();

    drop(receipt);
    let status = app.status().await.unwrap();
    assert!(
        status
            .get(service.fiber)
            .expect("accepted call keeps the service alive")
            .retired
    );
    let rejected = tools
        .execute(
            &spec,
            ToolContext {
                subject: ExecutionSubject::ConversationTurn(turn),
                agent,
                task: turn,
                run,
                workspace: workspace.path().into(),
                cancel: CancellationToken::new(),
                progress: mpsc::channel(1).0,
            },
            arguments(),
        )
        .await;
    assert_eq!(rejected, Err(Error::ToolUnavailable(TOOL.into())));
    assert!(
        client.snapshot().await.unwrap().tools[0]
            .finished_ms
            .is_none()
    );

    std::fs::rename(listing.join(ORIGINAL), listing.join(REPLACEMENT)).unwrap();
    release.notify_one();
    let completed = tokio::time::timeout(
        Duration::from_secs(5),
        wait_for_completion(&client, turn, run),
    )
    .await
    .expect("accepted call must drain after the gate releases");
    assert_model_result(&model, &spec, &completed, agent, run);
    tokio::time::timeout(
        Duration::from_secs(5),
        assert_historical_result(
            &client,
            &desktop,
            &journal_path,
            completed,
            agent,
            run,
        ),
    )
    .await
    .expect("historical compact and detail must render");

    tokio::time::timeout(Duration::from_secs(5), async {
        desktop.close().await.unwrap();
        client.shutdown().await.unwrap();
        app.shutdown().await.unwrap();
    })
    .await
    .expect("desktop and runtime must drain");
    assert_eq!(app.executor().live_endpoints(), 0);
}

fn assert_model_result(
    model: &RecordingModel,
    spec: &ToolSpec,
    completed: &Snapshot,
    agent: Id,
    run: Id,
) {
    let original_result = json!({"entries":[ORIGINAL]});
    let [execution] = completed.tools.as_slice() else {
        panic!(
            "expected only the accepted fs.list execution: {:?}",
            completed.tools
        );
    };
    assert_eq!(execution.tool_generation, spec.generation);
    assert_eq!(execution.output.as_ref(), Some(&original_result));
    assert_eq!(execution.error, None);
    let tool_message = result_message(
        &completed.sessions[&completed.agents[&agent].session].messages,
        run,
    );
    let model_result = json!({"ok":true,"result":original_result});
    assert_eq!(
        serde_json::from_str::<Value>(&tool_message.content).unwrap(),
        model_result
    );
    let requests = model.requests.borrow();
    assert_eq!(requests.len(), 2);
    assert!(requests[0].tools.contains(spec));
    assert!(!requests[1].tools.iter().any(|tool| tool.name == TOOL));
    let seen = result_message(&requests[1].messages, run);
    let (source, body) = seen.content.split_once('\n').unwrap();
    assert!(source.starts_with("[source session="), "{source}");
    assert_eq!(body, tool_message.content);
}

async fn assert_historical_result(
    client: &Client,
    desktop: &DesktopSession,
    journal_path: &Path,
    completed: Snapshot,
    agent: Id,
    run: Id,
) {
    let execution = &completed.tools[0];
    let session = completed.agents[&agent].session;
    let tool_message =
        result_message(&completed.sessions[&session].messages, run);
    let durable_before = Journal::read_latest(journal_path).unwrap();
    assert_eq!(
        durable_before.tools.as_slice(),
        std::slice::from_ref(execution)
    );
    let compact = refresh(desktop, completed.clone(), ORIGINAL).await;
    assert!(compact.contains("目录 listing · 1 项"), "{compact}");
    assert_historical_output(&compact);
    open_details(desktop, run).await;
    let detail = refresh(desktop, completed.clone(), "完整原始记录").await;
    assert!(detail.contains("完整原始记录"), "{detail}");
    assert!(detail.contains("\"entries\""), "{detail}");
    assert_historical_output(&detail);

    let after = client.snapshot().await.unwrap();
    assert_eq!(after.tools.as_slice(), std::slice::from_ref(execution));
    assert_eq!(after.runs.len(), 1);
    assert_eq!(
        result_message(
            &after.sessions[&after.agents[&agent].session].messages,
            run
        ),
        tool_message
    );
    let durable_after = Journal::read_latest(journal_path).unwrap();
    assert_eq!(durable_after.tools, durable_before.tools);
    assert_eq!(
        result_message(
            &durable_after.sessions[&after.agents[&agent].session].messages,
            run
        ),
        tool_message
    );
}

fn arguments() -> Value {
    json!({"path":"listing"})
}

fn result_message(messages: &[Message], run: Id) -> &Message {
    let mut results = messages.iter().filter(|message| {
        message.role == "tool"
            && message.call_id.as_deref() == Some(CALL)
            && message.run == Some(run)
    });
    let result = results
        .next()
        .expect("original tool result message missing");
    assert!(results.next().is_none(), "tool result was replayed");
    result
}

fn assert_historical_output(text: &str) {
    assert!(text.contains(ORIGINAL), "{text}");
    assert!(!text.contains(REPLACEMENT), "{text}");
    assert!(!text.contains(CUSTOM), "{text}");
    assert!(!text.contains("展示回退"), "{text}");
}

async fn wait_for_completion(client: &Client, turn: Id, run: Id) -> Snapshot {
    let mut changes = client.subscribe();
    loop {
        let snapshot = client.snapshot().await.unwrap();
        let execution = &snapshot.turns[&turn].execution;
        assert_ne!(execution.state, TaskState::Failed, "{:?}", snapshot.tools);
        if execution.state == TaskState::Completed {
            assert_eq!(snapshot.runs[&run].state, RunState::Completed);
            return snapshot;
        }
        if tokio::time::timeout(Duration::from_secs(3), changes.recv())
            .await
            .is_err()
        {
            let latest = client.snapshot().await.unwrap();
            panic!(
                "tool drain stalled: turn={:?}, run={:?}, tools={:?}",
                latest.turns[&turn].execution.state,
                latest.runs[&run].state,
                latest.tools,
            );
        }
    }
}

async fn mount_presenter(
    app: &Application,
    binding: String,
    generation: u64,
) -> composition_core::FiberId {
    let mut loader = Loader::new(app.executor(), app.interfaces());
    loader.backend("lua", composition_lua::LuaJit).unwrap();
    let source = include_str!("../fixtures/readable_presenter.lua")
        .replace("TOOL_INTERFACE", &binding)
        .replace(
            "REGISTRATION_DATA",
            &format!("{{tool={TOOL:?},generation={generation}}}"),
        );
    let presenter = loader
        .load(Definition {
            name: "test.fs-list-presenter".into(),
            backend: "lua".into(),
            source: super::support::lua(source),
            inject: vec![tool_presenters::INTERFACE.into(), binding.into()],
            provide: vec![],
        })
        .unwrap();
    app.mount(presenter, View::default()).await.unwrap()
}

async fn open_details(desktop: &DesktopSession, run: Id) {
    desktop
        .dispatch(InputAction::Invoke {
            action: "ui.tool.details".into(),
            args: json!({"run":run,"call":CALL}),
        })
        .await
        .unwrap();
}

async fn refresh(
    desktop: &DesktopSession,
    snapshot: Snapshot,
    expected: &str,
) -> String {
    desktop
        .dispatch(InputAction::Snapshot(Box::new(snapshot)))
        .await
        .unwrap();
    let changes = desktop.subscribe();
    loop {
        let before = *changes.borrow();
        desktop
            .dispatch(InputAction::Prepare {
                width: 110,
                height: 35,
            })
            .await
            .unwrap();
        let snapshot = desktop.inspect().await.unwrap();
        let active = snapshot
            .active
            .expect("test desktop must have an active tab");
        let text = snapshot
            .buffers
            .iter()
            .filter(|buffer| {
                snapshot.windows.iter().any(|window| {
                    window.buffer == buffer.id && window.tabs.contains(&active)
                })
            })
            .map(|buffer| buffer.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        if *changes.borrow() == before
            && text.contains(expected)
            && !text.contains("正在读取对话…")
            && !text.contains("正在准备详情与原始记录…")
        {
            return text;
        }
        tokio::task::yield_now().await;
    }
}

struct RecordingModel {
    script: ScriptedModel,
    requests: RefCell<Vec<ModelRequest>>,
}

impl RecordingModel {
    fn new() -> Self {
        let call = ToolCall {
            id: CALL.into(),
            name: TOOL.into(),
            arguments: arguments(),
        };
        Self {
            script: ScriptedModel(RefCell::new(VecDeque::from([
                Ok(vec![ModelEvent::Call(call), ModelEvent::Finished]),
                Ok(vec![ModelEvent::Text("done".into()), ModelEvent::Finished]),
            ]))),
            requests: RefCell::default(),
        }
    }
}

impl Model for RecordingModel {
    fn generate(
        &self,
        request: ModelRequest,
        events: mpsc::Sender<ModelEvent>,
        cancel: CancellationToken,
    ) -> LocalFuture<Result<()>> {
        self.requests.borrow_mut().push(request.clone());
        self.script.generate(request, events, cancel)
    }
}
