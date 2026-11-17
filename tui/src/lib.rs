//! Full-screen multi-agent scheduling client. Agent state remains authoritative.
mod bindings;
mod commands;
mod editor;
pub use bindings::Bindings;
mod render;
mod state;
use crossterm::{
    event::{
        DisableBracketedPaste, EnableBracketedPaste, Event, EventStream, KeyCode, KeyEventKind,
        KeyModifiers,
    },
    execute,
    terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode},
};
pub use editor::Editor;
use futures_util::StreamExt;
use next_agent::{Client, Command, Error, Result};
use ratatui::{Terminal, backend::CrosstermBackend};
pub use render::render;
pub use state::{Tab, Ui};
use std::io::{IsTerminal, stdout};

struct Guard;
impl Drop for Guard {
    fn drop(&mut self) {
        restore();
    }
}
fn restore() {
    let _ = disable_raw_mode();
    let _ = execute!(
        stdout(),
        DisableBracketedPaste,
        LeaveAlternateScreen,
        crossterm::cursor::Show
    );
}
/// Restore terminal state before unwinding; errors take the same RAII path.
pub async fn run(client: Client) -> Result<()> {
    run_with_bindings(client, Bindings::default()).await
}
pub async fn run_with_bindings(client: Client, bindings: Bindings) -> Result<()> {
    tracing::info!(event = "tui_started", "启动全屏终端");
    if !std::io::stdin().is_terminal() || !stdout().is_terminal() {
        return Err(Error::Configuration(
            "TUI requires a terminal; use --headless for redirected IO".into(),
        ));
    }
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        restore();
        previous(info);
    }));
    enable_raw_mode()?;
    let _guard = Guard;
    execute!(stdout(), EnterAlternateScreen, EnableBracketedPaste)?;
    let mut terminal = Terminal::new(CrosstermBackend::new(stdout()))?;
    let mut events = client.subscribe();
    let mut ui = Ui::new(client.snapshot().await?);
    let mut input = EventStream::new();
    let mut tick = tokio::time::interval(std::time::Duration::from_millis(33));
    let mut dirty = true;
    let mut refresh = false;
    let mut frames = 0_u8;
    let (completed, mut replies) = tokio::sync::mpsc::channel(16);
    let mut pending = Vec::new();
    while !ui.quitting {
        tokio::select! {
            event=input.next()=>match event{
                Some(Ok(Event::Key(key))) if key.kind==KeyEventKind::Press=>{
                    match key_action(&mut ui,bindings.map(key)){Ok(Some(command))=>{
                        let(client,completed)=(client.clone(),completed.clone());
                        let agent=if ui.auto_assign&&matches!(command,Command::CreateTask{..}){ui.agent().map(|a|a.id)}else{None};
                        ui.message="Request pending…".into();
                        pending.retain(|task:&tokio::task::JoinHandle<()>|!task.is_finished());
                        pending.push(tokio::task::spawn_local(async move{let result=submit(&client,command,agent).await;let _=completed.send(result).await;}));
                    },Ok(None)=>{},Err(error)=>ui.message=error.to_string()}
                    dirty=true;
                },
                Some(Ok(Event::Paste(text)))=>{ui.pane().editor.insert(&text);dirty=true;},
                Some(Ok(Event::Resize(..)))=>dirty=true,
                Some(Err(error))=>return Err(Error::Io(error.to_string())),None=>break,_=>{},
            },
            event=events.recv()=>{
                if event.is_err()||event.as_ref().is_ok_and(|e|e.sequence>ui.snapshot.sequence){refresh=true;}
            },
            Some(result)=replies.recv()=>{ui.message=match result{Ok(id)=>format!("Confirmed #{id}"),Err(error)=>error.to_string()};refresh=true;dirty=true;},
            _=tick.tick()=>{
                frames=(frames+1)%30;if frames==0&&ui.snapshot.agents.values().any(|a|a.current.is_some()){dirty=true;}
                if refresh{ui.update(client.snapshot().await?);refresh=false;dirty=true;}
                if dirty{
                    terminal.draw(|frame|render(frame,&mut ui))?;dirty=false;
                    if cfg!(debug_assertions)&&std::env::var_os("NEXT_AGENTS_TEST_PANIC").is_some(){panic!("terminal restoration test");}
                }
            },
        }
    }
    ui.message = "Stopping agents and collecting in-flight operations…".into();
    terminal.draw(|f| render(f, &mut ui))?;
    drop(replies);
    for request in pending {
        let _ = request.await;
    }
    client.shutdown().await?;
    tracing::info!(event = "tui_stopped", "终端执行收尾完成");
    Ok(())
}
async fn submit(
    client: &Client,
    command: Command,
    agent: Option<next_agent::Id>,
) -> Result<next_agent::Id> {
    let id = client.command(command).await?;
    if let Some(agent) = agent {
        client
            .command(Command::Assign {
                task: id,
                agent,
                revision: 0,
            })
            .await?;
    }
    Ok(id)
}
pub fn key_action(ui: &mut Ui, key: crossterm::event::KeyEvent) -> Result<Option<Command>> {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    if !ui.detail && !ctrl && !alt && !key.modifiers.contains(KeyModifiers::SHIFT) {
        let pane = ui.pane();
        let candidates = pane.completion.candidates(&pane.editor);
        if !candidates.is_empty() {
            match key.code {
                KeyCode::Up | KeyCode::Down => {
                    pane.completion.navigate(
                        if key.code == KeyCode::Up { -1 } else { 1 },
                        candidates.len(),
                    );
                    return Ok(None);
                }
                KeyCode::Tab | KeyCode::Enter => {
                    pane.completion.accept(&mut pane.editor);
                    return Ok(None);
                }
                KeyCode::Esc => {
                    pane.completion.dismiss();
                    return Ok(None);
                }
                _ => {}
            }
        }
    }
    if ctrl && key.code == KeyCode::Char('d') {
        ui.quitting = true;
        return Ok(None);
    }
    if ctrl && key.code == KeyCode::Char('c') {
        if !ui.pane().editor.text.is_empty() {
            ui.pane().editor.take();
            return Ok(None);
        }
        if let Some(agent) = ui.agent() {
            return Ok(Some(Command::CancelCurrent { agent: agent.id }));
        }
        return Ok(None);
    }
    if key.code == KeyCode::Esc {
        ui.detail = false;
        return Ok(None);
    }
    // 主视图使用 Alt+数字，F1～F4 不绑定任何默认动作
    if key.modifiers == KeyModifiers::ALT {
        let tab = match key.code {
            KeyCode::Char('1') => Some(Tab::Agents),
            KeyCode::Char('2') => Some(Tab::Tasks),
            KeyCode::Char('3') => Some(Tab::Inbox),
            KeyCode::Char('4') => Some(Tab::Components),
            _ => None,
        };
        if let Some(tab) = tab {
            ui.tab = tab;
            return Ok(None);
        }
    }
    if let KeyCode::F(index) = key.code {
        if (5..=9).contains(&index) {
            ui.detail = true;
            ui.detail_kind = index;
            ui.detail_scroll = 0;
        }
        return Ok(None);
    }
    if alt && matches!(key.code, KeyCode::Up | KeyCode::Down) {
        ui.navigate(if key.code == KeyCode::Up { -1 } else { 1 });
        return Ok(None);
    }
    if ui.pane().editor.text.is_empty() {
        if matches!(ui.tab, Tab::Tasks | Tab::Inbox)
            && matches!(key.code, KeyCode::Up | KeyCode::Down)
        {
            ui.navigate(if key.code == KeyCode::Up { -1 } else { 1 });
            return Ok(None);
        }
        if ui.tab == Tab::Inbox
            && let KeyCode::Char(c @ ('y' | 'n')) = key.code
            && let Some(i) = ui.interaction()
            && matches!(i.kind, next_agent::InteractionKind::Approval { .. })
        {
            return Ok(Some(Command::Answer {
                interaction: i.id,
                answer: if c == 'y' { "allow" } else { "deny" }.into(),
            }));
        }
        if ui.tab == Tab::Tasks
            && let Some(t) = ui.task()
        {
            let (id, revision) = (t.id, t.revision);
            match key.code {
                KeyCode::Char('a') => return Ok(Some(Command::Accept { task: id, revision })),
                KeyCode::Char('p') => return Ok(Some(Command::Pause { task: id, revision })),
                KeyCode::Char('r') => return Ok(Some(Command::Resume { task: id, revision })),
                KeyCode::Char('x') => {
                    return Ok(Some(Command::Cancel {
                        task: id,
                        revision,
                        cascade: true,
                    }));
                }
                _ => {}
            }
        }
    }
    match key.code {
        KeyCode::Enter if alt => ui.pane().editor.insert("\n"),
        KeyCode::Enter => {
            let text = ui.pane().editor.take();
            return ui.command(text);
        }
        KeyCode::Char(c) if !ctrl => ui.pane().editor.insert(&c.to_string()),
        KeyCode::Backspace => ui.pane().editor.backspace(),
        KeyCode::Delete => ui.pane().editor.delete(),
        KeyCode::Left => ui.pane().editor.left(),
        KeyCode::Right => ui.pane().editor.right(),
        KeyCode::Home => ui.pane().editor.home(),
        KeyCode::End => ui.pane().editor.end(),
        KeyCode::Up => {
            if ui.pane().editor.text.contains('\n') && !alt {
                ui.pane().editor.vertical(false);
            } else {
                ui.pane().editor.previous();
            }
        }
        KeyCode::Down => {
            if ui.pane().editor.text.contains('\n') && !alt {
                ui.pane().editor.vertical(true);
            } else {
                ui.pane().editor.next_history();
            }
        }
        KeyCode::PageUp => {
            if ui.detail {
                ui.detail_scroll = ui.detail_scroll.saturating_sub(10);
                return Ok(None);
            }
            let pane = ui.pane();
            pane.follow = false;
            pane.scroll = pane.scroll.saturating_sub(10);
        }
        KeyCode::PageDown => {
            if ui.detail {
                ui.detail_scroll = ui.detail_scroll.saturating_add(10);
                return Ok(None);
            }
            let pane = ui.pane();
            pane.follow = false;
            pane.scroll = pane.scroll.saturating_add(10);
        }
        KeyCode::Tab => {
            let text = ui.pane().editor.text.clone();
            if let Some(prefix) = text
                .split_whitespace()
                .last()
                .and_then(|w| w.strip_prefix('@'))
                && let Some(agent) = ui.agent()
            {
                let relative = std::path::Path::new(prefix);
                let parent = relative
                    .parent()
                    .filter(|p| !p.as_os_str().is_empty())
                    .unwrap_or(std::path::Path::new("."));
                if let Ok(path) =
                    next_agent::resolve(&agent.workspace, &parent.to_string_lossy(), false)
                {
                    let name = relative.file_name().unwrap_or_default().to_string_lossy();
                    if let Ok(entries) = std::fs::read_dir(path) {
                        let mut names = entries
                            .filter_map(|e| e.ok())
                            .filter(|e| e.file_name().to_string_lossy().starts_with(name.as_ref()))
                            .map(|e| e.file_name().to_string_lossy().into_owned())
                            .collect::<Vec<_>>();
                        names.sort();
                        if let Some(found) = names.first() {
                            let replacement = parent.join(found).to_string_lossy().into_owned();
                            let cut = text.len() - prefix.len();
                            ui.pane().editor.text = format!("{}{}", &text[..cut], replacement);
                            ui.pane().editor.cursor = ui.pane().editor.text.len();
                            return Ok(None);
                        }
                    }
                }
            }
            if ui.detail && ui.detail_kind == 9 {
                let pane = ui.pane();
                pane.completion.accept(&mut pane.editor);
            }
        }
        _ => {}
    }
    Ok(None)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn long_wrapped_history_keeps_final_reply_and_terminal_status_in_view() {
        for (width, height) in [(80, 24), (110, 30), (60, 18)] {
            let mut snapshot = next_agent::Snapshot::default();
            snapshot.agents.insert(
                1,
                next_agent::Agent {
                    id: 1,
                    name: "test".into(),
                    role: "reviewer".into(),
                    model: "main".into(),
                    workspace: ".".into(),
                    session: 1,
                    current: None,
                    queue: vec![],
                    revision: 0,
                    enabled: true,
                },
            );
            snapshot.sessions.insert(1,next_agent::Session{id:1,messages:vec![next_agent::Message::text("tool",serde_json::json!({"ok":true,"result":{"content":"很长的工具原文\n".repeat(2000)}}).to_string()),next_agent::Message::text("assistant",format!("{}\nFINAL_RESULT_VISIBLE", "longword 中文段落 wrapped words ".repeat(500)))],summaries:vec![],context_tokens:0,context_revision:0});
            snapshot.runs.insert(
                2,
                next_agent::Run {
                    id: 2,
                    agent: 1,
                    task: 3,
                    lease: 1,
                    state: next_agent::RunState::Completed,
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
            let mut terminal =
                Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
            terminal.draw(|f| render(f, &mut ui)).unwrap();
            let text = terminal
                .backend()
                .buffer()
                .content
                .iter()
                .map(|c| c.symbol())
                .collect::<String>();
            assert!(
                text.contains("FINAL_RESULT_VISIBLE"),
                "final result hidden at {width}x{height}"
            );
            let visible = text
                .chars()
                .filter(|c| !c.is_whitespace())
                .collect::<String>();
            assert!(visible.contains("本轮执行已完成"));
            assert!(ui.pane().scroll > 0);
        }
    }
    #[test]
    fn model_failure_is_visible_without_a_tool_call_and_keeps_partial_text() {
        let mut snapshot = next_agent::Snapshot::default();
        snapshot.agents.insert(
            1,
            next_agent::Agent {
                id: 1,
                name: "test".into(),
                role: "reviewer".into(),
                model: "main".into(),
                workspace: ".".into(),
                session: 1,
                current: None,
                queue: vec![],
                revision: 0,
                enabled: true,
            },
        );
        let mut ui = Ui::new(snapshot.clone());
        snapshot.runs.insert(
            2,
            next_agent::Run {
                id: 2,
                agent: 1,
                task: 3,
                lease: 1,
                state: next_agent::RunState::Failed,
                prompt: String::new(),
                tools: vec![],
                text: "partial reply".into(),
                error: Some(next_agent::Error::ModelHttp {
                    status: 400,
                    message: "Unsupported model name".into(),
                }),
                steps: 1,
                input_tokens: 0,
                output_tokens: 0,
                requests: vec![],
            },
        );
        ui.update(snapshot);
        assert!(ui.message.contains("HTTP 400"));
        let mut terminal = Terminal::new(ratatui::backend::TestBackend::new(100, 28)).unwrap();
        terminal.draw(|f| render(f, &mut ui)).unwrap();
        let text = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect::<String>();
        assert!(text.contains("HTTP 400"));
        assert!(text.contains("Unsupported model name"));
        assert!(text.contains("FAILED"));
        assert!(text.contains("partial reply"));
    }
    fn press(ui: &mut Ui, code: KeyCode) -> Option<Command> {
        key_action(
            ui,
            crossterm::event::KeyEvent::new(code, KeyModifiers::NONE),
        )
        .unwrap()
    }
    #[test]
    fn slash_candidates_select_without_executing_and_escape_restores_history() {
        let mut ui = Ui::new(next_agent::Snapshot::default());
        ui.pane().editor.insert("/task");
        assert!(press(&mut ui, KeyCode::Down).is_none());
        assert!(press(&mut ui, KeyCode::Enter).is_none());
        assert_eq!(ui.pane().editor.text, "/taskdep ");
        assert!(!ui.quitting);
        ui.pane().editor.take();
        ui.pane().editor.insert("/quit");
        assert!(press(&mut ui, KeyCode::Tab).is_none());
        assert!(!ui.quitting);
        assert_eq!(ui.pane().editor.text, "/quit ");
        press(&mut ui, KeyCode::Enter);
        assert!(ui.quitting);

        let mut ui = Ui::new(next_agent::Snapshot::default());
        ui.pane().editor.insert("older draft");
        ui.pane().editor.take();
        ui.pane().editor.insert("/mo");
        press(&mut ui, KeyCode::Esc);
        let pane = ui.pane();
        assert!(pane.completion.candidates(&pane.editor).is_empty());
        assert_eq!(pane.editor.text, "/mo");
        press(&mut ui, KeyCode::Up);
        assert_eq!(ui.pane().editor.text, "older draft");
    }
    #[test]
    fn slash_popup_renders_description_usage_and_selection_at_small_sizes() {
        for (width, height) in [(30, 8), (48, 12), (80, 24), (120, 32)] {
            let mut terminal =
                Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
            let mut ui = Ui::new(next_agent::Snapshot::default());
            ui.pane().editor.insert("/mo");
            terminal.draw(|frame| render(frame, &mut ui)).unwrap();
            if width >= 48 && height >= 12 {
                let text = terminal
                    .backend()
                    .buffer()
                    .content
                    .iter()
                    .map(|c| c.symbol())
                    .collect::<String>();
                // 缓冲区的宽字符续格可能为空格，比较时排除占位空白
                let visible = text
                    .chars()
                    .filter(|c| !c.is_whitespace())
                    .collect::<String>();
                assert!(visible.contains("斜杠命令"));
                assert!(visible.contains("切换当前agent的模型"));
                assert!(visible.contains("用法：/model模型别名"));
                assert!(!text.contains("/taskdep"));
            }
        }
    }
    #[test]
    fn view_shortcuts_use_alt_digits_and_leave_function_keys_unbound() {
        let mut ui = Ui::new(next_agent::Snapshot::default());
        ui.pane().editor.insert("未发送草稿");
        for (digit, tab) in [
            ('1', Tab::Agents),
            ('2', Tab::Tasks),
            ('3', Tab::Inbox),
            ('4', Tab::Components),
        ] {
            assert!(
                key_action(
                    &mut ui,
                    crossterm::event::KeyEvent::new(KeyCode::Char(digit), KeyModifiers::ALT)
                )
                .unwrap()
                .is_none()
            );
            assert_eq!(ui.tab, tab);
            assert_eq!(ui.pane().editor.text, "未发送草稿");
            for index in 1..=4 {
                assert!(
                    key_action(
                        &mut ui,
                        crossterm::event::KeyEvent::new(KeyCode::F(index), KeyModifiers::NONE)
                    )
                    .unwrap()
                    .is_none()
                );
                assert_eq!(ui.tab, tab);
                assert!(!ui.detail);
                assert_eq!(ui.pane().editor.text, "未发送草稿");
            }
        }
        ui.pane().editor.take();
        key_action(
            &mut ui,
            crossterm::event::KeyEvent::new(KeyCode::Char('1'), KeyModifiers::NONE),
        )
        .unwrap();
        assert_eq!(ui.pane().editor.text, "1");
    }
    #[test]
    fn focus_preserves_drafts_and_cancel_uses_authoritative_agent_scope() {
        let mut snapshot = next_agent::Snapshot::default();
        for id in [1, 2] {
            snapshot.agents.insert(
                id,
                next_agent::Agent {
                    id,
                    name: format!("agent{id}"),
                    role: "reviewer".into(),
                    model: "demo".into(),
                    workspace: std::path::PathBuf::from("."),
                    session: id,
                    current: None,
                    queue: vec![],
                    revision: 0,
                    enabled: true,
                },
            );
        }
        let mut ui = Ui::new(snapshot);
        ui.pane().editor.insert("first draft");
        ui.navigate(1);
        ui.pane().editor.insert("second draft");
        ui.navigate(-1);
        assert_eq!(ui.pane().editor.text, "first draft");
        ui.pane().editor.take();
        assert!(matches!(
            key_action(
                &mut ui,
                crossterm::event::KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)
            )
            .unwrap(),
            Some(Command::CancelCurrent { agent: 1 })
        ));
    }
    #[test]
    fn renders_narrow_and_full_screen() {
        for (width, height) in [(30, 8), (100, 30)] {
            let backend = ratatui::backend::TestBackend::new(width, height);
            let mut terminal = Terminal::new(backend).unwrap();
            let mut ui = Ui::new(next_agent::Snapshot::default());
            terminal.draw(|f| render(f, &mut ui)).unwrap();
            let text = terminal
                .backend()
                .buffer()
                .content
                .iter()
                .map(|c| c.symbol())
                .collect::<String>();
            assert!(text.to_lowercase().contains("agents"));
        }
    }
    #[test]
    fn drafts_are_independent_and_commands_are_revisioned() {
        let mut ui = Ui::new(next_agent::Snapshot::default());
        assert!(ui.command("/assign nonsense".into()).is_err());
        ui.pane().editor.insert("draft");
        let paste = "one\ntwo";
        ui.pane().editor.insert(paste);
        assert!(ui.pane().editor.text.contains(paste));
    }
}
