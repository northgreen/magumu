//! 真实Desktop绘制、主题仅paint与统一命令源码切换，不绕过输入派发
use composition_compat::ComponentValue;
use composition_compat::component_interface;
use composition_host::Application;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use magumu_run_controller::{
    DemoModel, Journal, Model, Tools, start_in_application,
};
use magumu_session_api::*;
use magumu_tui::{
    Bindings,
    components::{DesktopSession, InputAction, appearance},
    scene::{
        highlight::{Assignment, Theme},
        statistics,
    },
};
use ratatui::{Terminal, backend::TestBackend, buffer::Buffer, style::Color};
use std::{collections::BTreeMap, rc::Rc};

#[derive(composition_host::Component)]
struct Replacement {}
#[component_interface(namespace = "ui", name = "diagram_renderer", version = 1)]
impl Replacement {
    pub fn render(
        &self,
        request: magumu_tui::diagram::Request,
    ) -> composition_compat::Result<magumu_tui::diagram::Reply> {
        Ok(magumu_tui::diagram::Reply {
            generation: request.generation,
            backend: "test-replacement/v1".into(),
            rows: vec![magumu_tui::diagram::Row {
                text: "REPLACED_DIAGRAM".into(),
                group: "diagram.text".into(),
            }],
            columns: 16,
            source_detail: false,
            failure: None,
            diagnostic: String::new(),
        })
    }
}

async fn frame(desktop: &DesktopSession, width: u16) -> Buffer {
    desktop
        .dispatch(InputAction::Prepare { width, height: 40 })
        .await
        .unwrap();
    let mut terminal = Terminal::new(TestBackend::new(width, 40)).unwrap();
    terminal.draw(|frame| desktop.draw(frame)).unwrap();
    terminal.backend().buffer().clone()
}
fn screen(buffer: &Buffer) -> String {
    (0..buffer.area.height)
        .map(|y| {
            (0..buffer.area.width)
                .map(|x| buffer[(x, y)].symbol())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n")
}
async fn toggle(desktop: &DesktopSession, mode: &str, message: &str) {
    desktop
        .dispatch(InputAction::Paste(format!("/diagram-source {mode}")))
        .await
        .unwrap();
    desktop
        .dispatch(InputAction::Key(KeyEvent::new(
            KeyCode::Enter,
            KeyModifiers::NONE,
        )))
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            if desktop.inspect().await.unwrap().message.contains(message) {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
}
#[tokio::test]
async fn diagram_real_desktop_theme_only_paints_and_source_command_switches_both_ways()
 {
    tokio::task::LocalSet::new()
        .run_until(verify_desktop())
        .await;
}
async fn verify_desktop() {
    let app = Application::new();
    let magumu_run_controller::StartedSession {
        client,
        runtime: _runtime,
    } = start_in_application(
        app.clone(),
        magumu_run_controller::AgentSettings::demo(),
        BTreeMap::from([("demo".into(), Rc::new(DemoModel) as Rc<dyn Model>)]),
        Tools::in_application(app.clone()),
        Journal::memory(),
        Snapshot::default(),
    )
    .unwrap();
    let directory = tempfile::tempdir().unwrap();
    let agent = client
        .command(Command::CreateAgent {
            name: "diagrams".into(),
            role: "reviewer".into(),
            model: "demo".into(),
            workspace: directory.path().into(),
        })
        .await
        .unwrap();
    let desktop = DesktopSession::mount(&client, Bindings::default())
        .await
        .unwrap();
    let mut snapshot = client.snapshot().await.unwrap();
    let session = snapshot.agents[&agent].session;
    snapshot.sessions.get_mut(&session).unwrap().messages =
        vec![Message::text(
            "assistant",
            "```mermaid\nflowchart LR\n A[Start] --> B[End]\n```\n",
        )];
    desktop
        .dispatch(InputAction::Snapshot(Box::new(snapshot)))
        .await
        .unwrap();
    let initial = frame(&desktop, 120).await;
    assert!(screen(&initial).contains("Start"), "{}", screen(&initial));
    assert!(!screen(&initial).contains("flowchart LR"));
    frame(&desktop, 120).await;
    let inspected = desktop.inspect().await.unwrap();
    let buffer = inspected
        .buffers
        .iter()
        .find(|buffer| buffer.text.contains("Start"))
        .unwrap();
    let (buffer_id, buffer_revision) = (buffer.id, buffer.revision);
    let window = inspected
        .windows
        .iter()
        .find(|window| window.buffer == buffer_id && window.document.is_some())
        .unwrap();
    let (window_id, retained) = (window.id, window.document.clone());
    let before = statistics::snapshot();
    let painter = app
        .scope_root("diagram.theme", vec![appearance::CONTROL.into()])
        .await
        .unwrap();
    let control = painter.require(appearance::CONTROL).await.unwrap();
    let revision = desktop.appearance().unwrap().theme().revision;
    let theme = Theme {
        palette: BTreeMap::new(),
        groups: BTreeMap::from([(
            "diagram.text".into(),
            Assignment::Style {
                foreground: Some("red".into()),
                background: None,
                add: vec![],
                remove: vec![],
            },
        )]),
    };
    painter
        .call(
            &control,
            "replace",
            vec![
                composition_compat::Value::Unsigned(revision),
                theme.into_value().unwrap(),
            ],
        )
        .await
        .unwrap();
    let recolored = frame(&desktop, 120).await;
    let red = recolored
        .content
        .iter()
        .any(|cell| cell.symbol() == "S" && cell.fg == Color::Red);
    assert!(red, "图表文字必须使用独立主题");
    let after = statistics::snapshot();
    assert_eq!(before.markdown, after.markdown);
    assert_eq!(before.layout, after.layout);
    assert_eq!(before.content, after.content);
    assert_eq!(before.highlight, after.highlight);
    assert!(after.paint > before.paint);
    let inspected = desktop.inspect().await.unwrap();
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
        inspected
            .windows
            .iter()
            .find(|window| window.id == window_id)
            .unwrap()
            .document,
        retained
    );
    toggle(&desktop, "on", "显示源码").await;
    assert!(screen(&frame(&desktop, 120).await).contains("flowchart LR"));
    toggle(&desktop, "off", "显示图表").await;
    let restored = screen(&frame(&desktop, 120).await);
    assert!(restored.contains("Start"));
    assert!(!restored.contains("flowchart LR"));
    let narrow = screen(&frame(&desktop, 25).await);
    assert!(!narrow.contains("无法布局"));
    let old = app
        .provider(magumu_tui::diagram::INTERFACE)
        .await
        .unwrap()
        .unwrap();
    app.retire(old.fiber).await.unwrap();
    let replacement = app
        .install::<Replacement>(ReplacementInputs {})
        .await
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    let replaced = screen(&frame(&desktop, 120).await);
    assert!(replaced.contains("REPLACED_DIAGRAM"), "{replaced}");
    assert!(!replaced.contains("Start"));
    replacement.retire().await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    let fallback = screen(&frame(&desktop, 120).await);
    assert!(fallback.contains("flowchart LR"), "{fallback}");
    painter.close().await.unwrap();
    desktop.close().await.unwrap();
    client.shutdown().await.unwrap();
    app.shutdown().await.unwrap();
}
