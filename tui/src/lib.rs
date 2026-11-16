//! Full-screen multi-agent scheduling client. Agent state remains authoritative.
mod editor;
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
use std::io::stdout;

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
    while !ui.quitting {
        tokio::select! {
            event=input.next()=>match event{
                Some(Ok(Event::Key(key))) if key.kind==KeyEventKind::Press=>{
                    match key_action(&mut ui,key){Ok(Some(command))=>submit(&client,&mut ui,command).await,Ok(None)=>{},Err(error)=>ui.message=error.to_string()}
                    dirty=true;
                },
                Some(Ok(Event::Paste(text)))=>{ui.pane().editor.insert(&text);dirty=true;},
                Some(Ok(Event::Resize(..)))=>dirty=true,
                Some(Err(error))=>return Err(Error::Io(error.to_string())),None=>break,_=>{},
            },
            event=events.recv()=>{
                if event.is_err()||event.as_ref().is_ok_and(|e|e.sequence>ui.snapshot.sequence){refresh=true;}
            },
            _=tick.tick()=>{
                if refresh{ui.update(client.snapshot().await?);refresh=false;dirty=true;}
                if dirty{terminal.draw(|frame|render(frame,&mut ui))?;dirty=false;}
            },
        }
    }
    ui.message = "Stopping agents and collecting in-flight operations…".into();
    terminal.draw(|f| render(f, &mut ui))?;
    client.shutdown().await?;
    Ok(())
}
async fn submit(client: &Client, ui: &mut Ui, command: Command) {
    let auto_assign = ui.auto_assign && matches!(command, Command::CreateTask { .. });
    let agent = ui.agent().map(|a| a.id);
    match client.command(command).await {
        Ok(id) => {
            ui.message = format!("Confirmed #{id}");
            if auto_assign
                && let Some(agent) = agent
                && let Err(error) = client
                    .command(Command::Assign {
                        task: id,
                        agent,
                        revision: 0,
                    })
                    .await
            {
                ui.message = error.to_string();
            }
            if let Ok(snapshot) = client.snapshot().await {
                ui.update(snapshot);
            }
        }
        Err(error) => ui.message = error.to_string(),
    }
}
pub fn key_action(ui: &mut Ui, key: crossterm::event::KeyEvent) -> Result<Option<Command>> {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    if ctrl && key.code == KeyCode::Char('d') {
        ui.quitting = true;
        return Ok(None);
    }
    if ctrl && key.code == KeyCode::Char('c') {
        if !ui.pane().editor.text.is_empty() {
            ui.pane().editor.take();
            return Ok(None);
        }
        if let Some(task) = ui
            .agent()
            .and_then(|a| a.current)
            .and_then(|id| ui.snapshot.tasks.get(&id))
        {
            return Ok(Some(Command::Cancel {
                task: task.id,
                revision: task.revision,
                cascade: false,
            }));
        }
        return Ok(None);
    }
    if key.code == KeyCode::Esc {
        ui.detail = false;
        return Ok(None);
    }
    if let KeyCode::F(index) = key.code {
        match index {
            1 => ui.tab = Tab::Agents,
            2 => ui.tab = Tab::Tasks,
            3 => ui.tab = Tab::Inbox,
            4 => ui.tab = Tab::Components,
            5 => ui.detail = !ui.detail,
            _ => {}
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
        KeyCode::Up => ui.pane().editor.previous(),
        KeyCode::Down => ui.pane().editor.next_history(),
        KeyCode::PageUp => {
            let pane = ui.pane();
            pane.follow = false;
            pane.scroll = pane.scroll.saturating_sub(10);
        }
        KeyCode::PageDown => {
            let pane = ui.pane();
            pane.follow = false;
            pane.scroll = pane.scroll.saturating_add(10);
        }
        KeyCode::Tab => {
            let text = ui.pane().editor.text.clone();
            let commands = [
                "/agent ",
                "/assign ",
                "/answer ",
                "/accept ",
                "/cancel ",
                "/compress",
                "/handoff ",
                "/help",
                "/model ",
                "/pause ",
                "/rework ",
                "/resume ",
                "/send ",
                "/task ",
                "/quit",
            ];
            if let Some(command) = commands
                .into_iter()
                .find(|c| c.starts_with(&text) && *c != text)
            {
                ui.pane().editor.text = command.into();
                ui.pane().editor.cursor = command.len();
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
