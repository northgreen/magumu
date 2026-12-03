//! 准备与core投影之间更新正文/提供者时，不得把源码回退缓存成稳定历史。
use super::*;
use magumu_orchestration::*;
use std::collections::BTreeMap;

const DIAGRAM: &str =
    "```mermaid\nflowchart LR\n A[PreparedStart] --> B[PreparedEnd]\n```\n";

#[tokio::test]
async fn stale_native_projection_cannot_poison_stable_markdown_history() {
    tokio::task::LocalSet::new().run_until(verify()).await;
}

async fn verify() {
    let application = Application::new();
    let client = start_in_application(
        application.clone(),
        magumu_orchestration::AgentSettings::demo(),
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
