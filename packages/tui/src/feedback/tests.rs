//! 虚拟单调时钟通过真实TestBackend核验易失反馈与正文修订隔离。
use super::*;
use magumu_session_api::{Agent, ExecutionSubject, Run, Snapshot};
use ratatui::{Terminal, backend::TestBackend};

fn fixture() -> Ui {
    let mut snapshot = Snapshot::default();
    snapshot.agents.insert(
        1,
        Agent {
            backend: None,
            id: 1,
            name: "反馈测试".into(),
            role: "reviewer".into(),
            model: "local".into(),
            workspace: ".".into(),
            session: 1,
            current: Some(2),
            queue: vec![],
            revision: 0,
            enabled: true,
        },
    );
    snapshot.runs.insert(
        3,
        Run {
            id: 3,
            agent: 1,
            task: 2,
            subject: ExecutionSubject::Task(2),
            lease: 1,
            state: RunState::ExecutingTools,
            prompt: String::new(),
            tools: vec![],
            text: String::new(),
            error: None,
            steps: 1,
            input_tokens: 0,
            output_tokens: 0,
            requests: vec![],
        },
    );
    let mut ui = Ui::new(snapshot);
    ui.snapshot.tools.push(ToolExecution {
        tool_session: None,
        tool_generation: 1,
        approval: None,
        id: "clock".into(),
        run: 3,
        agent: 1,
        name: "long-tool".into(),
        arguments: serde_json::Value::Null,
        state: "Executing".into(),
        output: None,
        error: None,
        progress: String::new(),
        started_ms: ui.feedback_clock.unix_ms,
        finished_ms: None,
    });
    ui
}

fn screen(ui: &Ui) -> String {
    let mut terminal = Terminal::new(TestBackend::new(120, 30)).unwrap();
    terminal
        .draw(|frame| crate::render::render(frame, ui))
        .unwrap();
    terminal
        .backend()
        .buffer()
        .content()
        .iter()
        .map(|cell| cell.symbol())
        .collect()
}

#[test]
fn elapsed_seconds_advance_without_touching_body_revisions() {
    let mut ui = fixture();
    let origin = ui.feedback_clock.origin;
    let revisions = ui
        .desktop
        .buffers()
        .map(|buffer| (buffer.id, buffer.revision))
        .collect::<Vec<_>>();
    ui.feedback_clock
        .advance(origin + Duration::from_millis(1200));
    let before = screen(&ui);
    assert!(before.contains("long-tool 1.2s"), "{before}");
    ui.feedback_clock
        .advance(origin + Duration::from_millis(2300));
    let after = screen(&ui);
    assert!(after.contains("long-tool 2.3s"), "{after}");
    assert_ne!(before, after);
    assert_eq!(
        revisions,
        ui.desktop
            .buffers()
            .map(|buffer| (buffer.id, buffer.revision))
            .collect::<Vec<_>>()
    );
    ui.snapshot.tools[0].finished_ms = Some(ui.feedback_clock.unix_ms + 2345);
    ui.snapshot.runs.get_mut(&3).unwrap().state = RunState::Completed;
    assert!(!active(&ui));
    let final_screen = screen(&ui);
    ui.feedback_clock.advance(origin + Duration::from_secs(100));
    assert_eq!(screen(&ui), final_screen);
    assert!(final_screen.contains("long-tool 2.3s"));
}

#[test]
fn waiting_keeps_a_static_glyph_and_preserves_editor_cursor() {
    let mut ui = fixture();
    ui.snapshot.runs.get_mut(&3).unwrap().state = RunState::AwaitingInput;
    let origin = ui.feedback_clock.origin;
    let before = label(&ui, 1).unwrap();
    assert!(before.starts_with(" · 等待"));
    assert!(!active(&ui));
    // 生产静态状态没有时钟帧；主动绘制也保留同一静态反馈。
    let first = screen(&ui);
    assert_eq!(screen(&ui), first);
    ui.snapshot.tools[0].finished_ms = Some(ui.feedback_clock.unix_ms + 950);
    ui.snapshot.runs.get_mut(&3).unwrap().state = RunState::Completed;
    ui.feedback_clock.advance(origin + Duration::from_secs(10));
    assert!(label(&ui, 1).unwrap().contains("950ms"));
}

#[test]
fn cleared_session_releases_old_feedback() {
    let mut ui = fixture();
    ui.snapshot.run_sessions.insert(3, 1);
    ui.snapshot.agents.get_mut(&1).unwrap().session = 2;
    assert!(!active(&ui));
    assert_eq!(label(&ui, 1), None);
}

#[test]
fn returned_fast_tool_keeps_its_time_and_running_tool_keeps_focus() {
    let mut ui = fixture();
    let mut fast = ui.snapshot.tools[0].clone();
    fast.id = "fast".into();
    fast.name = "fast-tool".into();
    fast.state = "awaiting_batch".into();
    fast.finished_ms = Some(fast.started_ms + 25);
    ui.snapshot.tools.push(fast);
    let origin = ui.feedback_clock.origin;
    ui.feedback_clock.advance(origin + Duration::from_secs(40));
    assert!(screen(&ui).contains("long-tool 40.0s"));
    assert_eq!(tool_duration(&ui.snapshot.tools[1], u64::MAX), "25ms");

    ui.snapshot.tools[0].state = "awaiting_batch".into();
    ui.snapshot.tools[0].finished_ms = Some(ui.feedback_clock.now_ms());
    let waiting = label(&ui, 1).unwrap();
    assert!(waiting.contains("等待同批工具"));
    assert!(waiting.contains("fast-tool 25ms"));
    assert!(waiting.starts_with(" ·"));
    assert!(!active(&ui));
}

#[test]
fn resource_confirmation_identifies_the_waiting_tool() {
    let mut ui = fixture();
    ui.snapshot.tools[0].state = "awaiting_resource".into();
    ui.snapshot.runs.get_mut(&3).unwrap().state = RunState::AwaitingInput;
    let mut fast = ui.snapshot.tools[0].clone();
    fast.id = "fast".into();
    fast.name = "fast-tool".into();
    fast.state = "awaiting_batch".into();
    fast.finished_ms = Some(fast.started_ms + 10);
    ui.snapshot.tools.push(fast);
    assert!(!active(&ui));
    let waiting = label(&ui, 1).unwrap();
    assert!(waiting.starts_with(" · 等待资源确认"));
    assert!(waiting.contains("long-tool"));
    assert!(!waiting.contains("fast-tool"));
}
