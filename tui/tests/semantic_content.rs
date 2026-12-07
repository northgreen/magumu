//! 真正内置会话与工具经Document适配进入scene；主题替换只能增加paint计数
use composition_compat::{ComponentValue, Value};
use composition_host::Application;
use magumu_run_controller::{
    DemoModel, Journal, Model, Tools, start_in_application,
};
use magumu_session_api::*;
use magumu_tui::components::tool_presenters::wire;
#[path = "../../tool-presenter-module/src/presenter.rs"]
mod full_presenter;
use magumu_tui::scene::highlight::{Assignment, Theme};
use magumu_tui::{
    Bindings,
    components::{DesktopSession, InputAction, appearance},
    scene::statistics,
};
use ratatui::{Terminal, backend::TestBackend, buffer::Buffer, style::Color};
use serde_json::json;
use std::{collections::BTreeMap, rc::Rc};

async fn frame(desktop: &DesktopSession) -> Buffer {
    let changes = desktop.subscribe();
    // 正式组件可在await期间发布目录；按生产循环消费失效通知，
    // 保留每轮Prepare自身的全部预算，只绘制已经收敛的候选。
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let before = *changes.borrow();
            desktop
                .dispatch(InputAction::Prepare {
                    width: 140,
                    height: 55,
                })
                .await
                .unwrap();
            if *changes.borrow() == before {
                break;
            }
        }
    })
    .await
    .expect("真实内容准备必须在有界时间内收敛");
    let mut terminal = Terminal::new(TestBackend::new(140, 55)).unwrap();
    terminal.draw(|frame| desktop.draw(frame)).unwrap();
    terminal.backend().buffer().clone()
}
fn cell<'a>(cells: &'a Buffer, label: &str) -> &'a ratatui::buffer::Cell {
    for y in 0..cells.area.height {
        for x in 0..cells.area.width {
            if label.chars().enumerate().all(|(index, ch)| {
                x + (index as u16) < cells.area.width
                    && cells[(x + index as u16, y)].symbol() == ch.to_string()
            }) {
                return &cells[(x, y)];
            }
        }
    }
    let visible = (0..cells.area.height)
        .map(|y| {
            (0..cells.area.width)
                .map(|x| cells[(x, y)].symbol())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n");
    panic!("未显示内置内容：{label}\n{visible}")
}
#[tokio::test]
async fn theme_recolors_real_conversation_code_cards_and_tools_without_reprojection_or_layout()
 {
    tokio::task::LocalSet::new().run_until(scenario()).await;
}

async fn scenario() {
    let app = Application::new();
    let dir = tempfile::tempdir().unwrap();
    let tools = Tools::in_application(app.clone());
    let _registrations = tools
        .builtins_with_attachments(magumu_run_controller::AttachmentStore::new(
            dir.path().join("attachments"),
        ))
        .unwrap();
    let read_spec = tools
        .snapshot()
        .into_iter()
        .find(|spec| spec.name == "fs.read")
        .unwrap();
    let magumu_run_controller::StartedSession {
        client,
        runtime: _runtime,
    } = start_in_application(
        app.clone(),
        magumu_run_controller::AgentSettings::demo(),
        BTreeMap::from([("demo".into(), Rc::new(DemoModel) as Rc<dyn Model>)]),
        tools,
        Journal::memory(),
        Snapshot::default(),
    )
    .unwrap();
    let agent = client
        .command(Command::CreateAgent {
            name: "semantic".into(),
            role: "reviewer".into(),
            model: "demo".into(),
            workspace: dir.path().into(),
        })
        .await
        .unwrap();
    app.install::<magumu_syntax_engine::Syntax>(
        magumu_syntax_engine::SyntaxInputs {},
    )
    .await
    .unwrap();
    app.install::<full_presenter::ToolPresenter>(
        full_presenter::ToolPresenterInputs {},
    )
    .await
    .unwrap();
    let desktop = DesktopSession::mount(&client, Bindings::default())
        .await
        .unwrap();
    let mut state = client.snapshot().await.unwrap();
    assert!(
        state.catalog.iter().any(|spec| {
            spec.name == read_spec.name
                && spec.generation == read_spec.generation
        }),
        "真实Snapshot必须携带fs.read当前代次目录：{:?}",
        state.catalog
    );
    let session = state.agents[&agent].session;
    let mut assistant = Message::text(
        "assistant",
        concat!(
            "# HEADING_MARKER\n\n**bold *nested***\n\n",
            "```rust\nfn main() { let n = 42; }\n```\n\n",
            "| field | value |\n| --- | --- |\n",
            "| TABLE_MARKER | retained |\n",
        ),
    );
    assistant.run = Some(900);
    assistant.calls.push(ToolCall {
        id: "semantic-call".into(),
        name: "fs.read".into(),
        arguments: json!({"path":"sample.rs"}),
    });
    state.sessions.get_mut(&session).unwrap().messages =
        vec![Message::text("user", "USER_MARKER 中文👩‍💻"), assistant];
    state.tools.push(ToolExecution {
        id: "semantic-call".into(),
        run: 900,
        agent,
        tool_session: Some(app.instance_id().into()),
        tool_generation: read_spec.generation,
        approval: None,
        name: "fs.read".into(),
        arguments: json!({"path":"sample.rs"}),
        state: "Completed".into(),
        output: Some(json!({
            "content":"fn tool_source() { let value = 73; }"
        })),
        error: None,
        progress: String::new(),
        started_ms: 1,
        finished_ms: Some(2),
    });
    // 本场景验收已准备正文的主题切换；冷grammar/query构造属于准备阶段。
    // 通过同Application的正式客户端预备，UI调用仍受原100ms预算约束。
    prepare_presenter(&app, state.tools.last().unwrap().clone()).await;
    desktop
        .dispatch(InputAction::Snapshot(Box::new(state)))
        .await
        .unwrap();
    let initial = frame(&desktop).await;
    cell(&initial, "USER_MARKER");
    cell(&initial, "HEADING_MARKER");
    cell(&initial, "tool_source");
    cell(&initial, "TABLE_MARKER");
    let painter = app
        .scope_root("semantic.theme", vec![appearance::CONTROL.into()])
        .await
        .unwrap();
    let control = painter.require(appearance::CONTROL).await.unwrap();
    // 先使组件目录、内容与主题提供者观察进入稳定状态
    frame(&desktop).await;
    let inspected = desktop.inspect().await.unwrap();
    for buffer in &inspected.buffers {
        assert!(!buffer.text.contains("展示回退"), "{}", buffer.text);
    }
    let buffer = inspected
        .buffers
        .iter()
        .find(|buffer| buffer.text.contains("USER_MARKER"))
        .unwrap();
    let buffer_id = buffer.id;
    let buffer_revision = buffer.revision;
    let window = inspected
        .windows
        .iter()
        .find(|window| window.buffer == buffer_id && window.document.is_some())
        .unwrap();
    let window_id = window.id;
    let retained = window.document.clone().unwrap();
    assert!(retained.nodes > 1 && retained.text_pages > 0 && retained.rows > 0);
    let mut revision = desktop.appearance().unwrap().theme().revision;
    for (foreground, background, expected_fg, expected_bg) in [
        ("red", "magenta", Color::Red, Color::Magenta),
        ("blue", "green", Color::Blue, Color::Green),
    ] {
        let before = statistics::snapshot();
        let groups = [
            ("ui.surface", Some("white"), Some("black")),
            ("user.surface", None, Some(background)),
            ("tool.surface", None, Some(background)),
            ("markdown.heading", Some(foreground), None),
            ("syntax.keyword", Some(foreground), None),
            ("syntax.function", Some(foreground), None),
        ]
        .into_iter()
        .map(|(name, foreground, background)| {
            (
                name.into(),
                Assignment::Style {
                    foreground: foreground.map(str::to_owned),
                    background: background.map(str::to_owned),
                    add: vec![],
                    remove: vec![],
                },
            )
        })
        .collect();
        let theme = Theme {
            palette: BTreeMap::new(),
            groups,
        };
        painter
            .call(
                &control,
                "replace",
                vec![Value::Unsigned(revision), theme.into_value().unwrap()],
            )
            .await
            .unwrap();
        revision += 1;
        let cells = frame(&desktop).await;
        assert_eq!(cell(&cells, "USER_MARKER").bg, expected_bg);
        assert_eq!(cell(&cells, "tool_source").bg, expected_bg);
        assert_eq!(cell(&cells, "HEADING_MARKER").fg, expected_fg);
        assert_eq!(cell(&cells, "fn main").fg, expected_fg);
        assert_eq!(cell(&cells, "tool_source").fg, expected_fg);
        let after = statistics::snapshot();
        let inspected = desktop.inspect().await.unwrap();
        assert_eq!(
            inspected
                .windows
                .iter()
                .find(|window| window.id == window_id)
                .unwrap()
                .document
                .as_ref(),
            Some(&retained),
            "换主题必须复用真正Window/Buffer的保留树和节点几何"
        );
        assert_eq!(
            inspected
                .buffers
                .iter()
                .find(|buffer| buffer.id == buffer_id)
                .unwrap()
                .revision,
            buffer_revision
        );
        assert_eq!(
            (after.content, after.markdown, after.highlight, after.layout),
            (
                before.content,
                before.markdown,
                before.highlight,
                before.layout
            ),
            "换主题不能重跑内容组件、Markdown、Tree-sitter或节点几何"
        );
        assert!(after.paint > before.paint);
    }
    painter.close().await.unwrap();
    desktop.close().await.unwrap();
    client.shutdown().await.unwrap();
    app.shutdown().await.unwrap();
}

/// 实际调用正式展示器，预备实例私有语法缓存并检查组件返回的语义组。
async fn prepare_presenter(app: &Application, execution: ToolExecution) {
    use magumu_tui::components::tool_presenters::{
        Mode, Request, ToolPresenterClient,
    };
    let name = "ui.tool_presenter/v2";
    let scope = app
        .scope_root("semantic.presenter.prepare", vec![name.into()])
        .await
        .unwrap();
    let object = scope.require(name).await.unwrap();
    let presenter = ToolPresenterClient::new(object, scope.context()).unwrap();
    let document = presenter
        .project(Request {
            version: 2,
            mode: Mode::Compact,
            content_version: "semantic.fixture".into(),
            execution,
        })
        .await
        .unwrap();
    let value = serde_json::to_string(&document).unwrap();
    assert!(value.contains("syntax.function"), "{value}");
    scope.close().await.unwrap();
}
