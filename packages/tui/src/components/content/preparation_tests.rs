//! 准备与core投影之间更新正文/提供者时，不得把源码回退缓存成稳定历史。
use super::*;
use composition_host::Application;
use magumu_run_controller::{
    DemoModel, Journal, Model, Tools, start_in_application,
};
use magumu_session_api::*;
use std::collections::BTreeMap;
#[path = "sidebar_generation_tests.rs"]
mod sidebar_generation_tests;

const DIAGRAM: &str =
    "```mermaid\nflowchart LR\n A[PreparedStart] --> B[PreparedEnd]\n```\n";

#[tokio::test]
async fn stale_native_projection_cannot_poison_stable_markdown_history() {
    tokio::task::LocalSet::new().run_until(verify()).await;
}

async fn verify() {
    let application = Application::new();
    let magumu_run_controller::StartedSession {
        client,
        runtime: _runtime,
    } = start_in_application(
        application.clone(),
        magumu_run_controller::AgentSettings::demo(),
        BTreeMap::from([("demo".into(), Rc::new(DemoModel) as Rc<dyn Model>)]),
        Tools::in_application(application.clone()),
        Journal::memory(),
        Snapshot::default(),
    )
    .unwrap();
    let directory = tempfile::tempdir().unwrap();
    let agent = client
        .command(Command::CreateAgent {
            name: "prepared".into(),
            role: "reviewer".into(),
            model: "demo".into(),
            workspace: directory.path().into(),
        })
        .await
        .unwrap();
    let mut snapshot = client.snapshot().await.unwrap();
    let session = snapshot.agents[&agent].session;
    snapshot.sessions.get_mut(&session).unwrap().messages =
        vec![Message::text("assistant", DIAGRAM)];
    let state = Rc::new(RefCell::new(Ui::new(snapshot)));
    crate::render::begin_prepare(
        &mut state.borrow_mut(),
        ratatui::layout::Rect::new(0, 0, 120, 40),
    );
    let buffer = state
        .borrow()
        .desktop
        .buffers()
        .find(|buffer| buffer.content.kind == BufferKind::Conversation)
        .unwrap()
        .id;
    let root = application
        .scope_root("prepare-test", vec![])
        .await
        .unwrap();
    let (changes, _) = watch::channel(0);
    let source = Rc::new(ContentSource {
        state: state.clone(),
        changes,
        token: CancellationToken::new(),
        revision: 0,
        authority: None,
    })
    .export(&application.executor(), root.context())
    .unwrap();
    let source_id = source.identity();
    let source = ObjectRef::new(source).unwrap();
    let provider = ContentProvider {
        state: state.clone(),
        kind: BufferKind::Conversation,
        identity: root.context().identity(),
        history: Default::default(),
        workers: std::sync::Arc::new(tokio::sync::Semaphore::new(1)),
        latest: RefCell::new(Default::default()),
    };
    let document = Rc::new(RefCell::new(None));

    // 两个独立失效来源：新快照、同正文的新准备ticket。
    for newer_ticket in [false, true] {
        let generation = state.borrow().content_generation;
        let current = state.borrow().diagram_preparation.clone();
        let preparation = crate::diagram::Preparation::new(current.clone());
        if newer_ticket {
            current.next();
        } else {
            state.borrow_mut().content_generation += 1;
        }
        state.borrow_mut().native_documents.insert(
            source_id,
            NativeSlot {
                owner: provider.identity,
                document: document.clone(),
                prepared: PreparedContent {
                    generation,
                    preparation,
                },
                cancel: CancellationToken::new(),
            },
        );
        let result = provider
            .project(request(buffer, agent), source.clone())
            .await;
        assert!(result.is_err(), "过期批次不能读取尚未准备的新正文");
        assert!(document.borrow().is_none());
        assert!(state.borrow().history_lines.borrow().is_empty());
    }

    // 新批次仍能发现完整正文，经真实renderer准备后恢复，不靠切主题或重跑模型。
    let preparation = crate::diagram::Preparation::new(
        state.borrow().diagram_preparation.clone(),
    );
    let sources = crate::render::content::markdown_sources(&state.borrow());
    assert!(sources.iter().any(|source| source.text == DIAGRAM));
    let _markdown = crate::render::markdown::prepare_guarded(
        sources,
        Some(preparation.clone()),
    )
    .await
    .unwrap();
    let generation = state.borrow().content_generation;
    state.borrow_mut().native_documents.insert(
        source_id,
        NativeSlot {
            owner: provider.identity,
            document: document.clone(),
            prepared: PreparedContent {
                generation,
                preparation,
            },
            cancel: CancellationToken::new(),
        },
    );
    assert!(
        provider
            .project(request(buffer, agent), source)
            .await
            .unwrap()
            .is_none()
    );
    let document = document.borrow_mut().take().unwrap().unwrap();
    let text = document
        .blocks
        .iter()
        .flat_map(|block| block.lines.iter())
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(text.contains("PreparedStart"), "{text}");
    assert!(!text.contains("flowchart LR"), "{text}");
    state.borrow_mut().native_documents.clear();
    root.close().await.unwrap();
    client.shutdown().await.unwrap();
    application.shutdown().await.unwrap();
}

fn request(buffer: BufferId, agent: Id) -> ContentRequest {
    ContentRequest {
        buffer: buffer.0,
        agent: Some(agent),
        revision: 0,
        kind: BufferKind::Conversation,
        query: String::new(),
        tool_reference: None,
    }
}

struct FairProjection {
    state: Rc<RefCell<Ui>>,
    changes: watch::Sender<u64>,
    calls: RefCell<Vec<BufferKind>>,
    invalidate_body: std::cell::Cell<bool>,
}

#[component_interface(namespace = "ui", name = "fair_projection", version = 2)]
impl FairProjection {
    pub async fn project(
        &self,
        request: ContentRequest,
        _source: ObjectRef<ContentSource>,
    ) -> composition_compat::Result<Option<Document>> {
        self.calls.borrow_mut().push(request.kind);
        if request.kind == BufferKind::Conversation
            && self.invalidate_body.get()
        {
            self.changes.send_modify(|revision| *revision += 1);
            tokio::task::yield_now().await;
            return Ok(Some(Document::text("STALE_BODY")));
        }
        let projection = crate::render::project_buffer(
            &self.state.borrow(),
            BufferId(request.buffer),
        );
        Ok(Some(Document::capture(projection)))
    }
}

#[tokio::test]
async fn invalidated_body_batches_still_serve_visible_chrome() {
    tokio::task::LocalSet::new()
        .run_until(verify_fair_projection())
        .await;
}

async fn verify_fair_projection() {
    let application = Application::new();
    let magumu_run_controller::StartedSession {
        client,
        runtime: _runtime,
    } = start_in_application(
        application.clone(),
        magumu_run_controller::AgentSettings::demo(),
        BTreeMap::from([("demo".into(), Rc::new(DemoModel) as Rc<dyn Model>)]),
        Tools::in_application(application.clone()),
        Journal::memory(),
        Snapshot::default(),
    )
    .unwrap();
    let directory = tempfile::tempdir().unwrap();
    for name in ["FirstFocus", "SecondFocus"] {
        client
            .command(Command::CreateAgent {
                name: name.into(),
                role: "reviewer".into(),
                model: "demo".into(),
                workspace: directory.path().into(),
            })
            .await
            .unwrap();
    }
    let state =
        Rc::new(RefCell::new(Ui::new(client.snapshot().await.unwrap())));
    state.borrow_mut().initialize_workspace();
    let root = application
        .scope_root("fair-prepare-test", vec![])
        .await
        .unwrap();
    let (changes, _) = watch::channel(0);
    let service = Rc::new(FairProjection {
        state: state.clone(),
        changes: changes.clone(),
        calls: Default::default(),
        invalidate_body: std::cell::Cell::new(true),
    });
    for kind in KINDS {
        let published = service.clone();
        let descriptor = contract(*kind);
        application
            .provide(descriptor.clone(), move |owner, executor| {
                let published = published.clone();
                let interface = descriptor.interface.clone();
                Box::pin(async move {
                    published.export_owned(
                        &executor,
                        owner.core_owner(),
                        interface,
                    )
                })
            })
            .await
            .unwrap();
    }
    let area = ratatui::layout::Rect::new(0, 0, 120, 40);
    crate::render::begin_prepare(&mut state.borrow_mut(), area);
    let visible = state
        .borrow()
        .desktop
        .arrange(area)
        .into_iter()
        .map(|placement| {
            state
                .borrow()
                .desktop
                .window(placement.window)
                .unwrap()
                .buffer
        })
        .collect::<BTreeSet<_>>();
    let body = *visible
        .iter()
        .find(|id| {
            state.borrow().desktop.buffer(**id).unwrap().content.kind
                == BufferKind::Conversation
        })
        .unwrap();
    prepare(&application, &root.context(), &state, &changes, 120, 40)
        .await
        .unwrap();
    let main = state.borrow().default_view_window.unwrap();
    state.borrow_mut().focus_window(main).unwrap();
    state.borrow_mut().navigate_agent(1);
    assert_eq!(state.borrow().agent().unwrap().name, "SecondFocus");
    for _ in 0..visible.len() {
        prepare(&application, &root.context(), &state, &changes, 120, 40)
            .await
            .unwrap();
    }
    for kind in [
        BufferKind::Conversation,
        BufferKind::Header,
        BufferKind::Status,
        BufferKind::Agents,
    ] {
        assert!(
            service.calls.borrow().contains(&kind),
            "{kind:?} must receive a turn"
        );
    }
    {
        let state = state.borrow();
        assert!(
            state
                .desktop
                .buffer(body)
                .unwrap()
                .content
                .lines
                .iter()
                .all(|line| !line.to_string().contains("STALE_BODY"))
        );
        for kind in [BufferKind::Header, BufferKind::Status, BufferKind::Agents]
        {
            let buffer = state
                .desktop
                .buffers()
                .find(|buffer| buffer.content.kind == kind)
                .unwrap();
            assert!(buffer.content.provider.is_some(), "{kind:?} must commit");
        }
        let status = state
            .desktop
            .buffers()
            .find(|buffer| buffer.content.kind == BufferKind::Status)
            .unwrap();
        let status = status
            .content
            .lines
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(status.contains("SecondFocus"), "{status}");
        assert!(!status.contains("FirstFocus"), "{status}");
    }
    service.invalidate_body.set(false);
    // 原焦点正文已隐藏；游标失去可见目标时回到正文优先的首项。
    state.borrow_mut().content_resume = Some(body);
    service.calls.borrow_mut().clear();
    prepare(&application, &root.context(), &state, &changes, 120, 40)
        .await
        .unwrap();
    assert_eq!(
        service.calls.borrow().first(),
        Some(&BufferKind::Conversation)
    );
    let current_body = state.borrow().agent_buffers
        [&state.borrow().agent().unwrap().id]
        .conversation;
    assert!(
        state
            .borrow()
            .desktop
            .buffer(current_body)
            .unwrap()
            .content
            .provider
            .is_some()
    );
    root.close().await.unwrap();
    client.shutdown().await.unwrap();
    application.shutdown().await.unwrap();
    assert_eq!(application.executor().live_endpoints(), 0);
}
