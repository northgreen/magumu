use crate::{BufferKind, Ui, View, framework};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use next_agent::{Command, Error, Result};

pub fn key_action(ui: &mut Ui, key: KeyEvent) -> Result<Option<Command>> {
    let before = ui.edit_before();
    let result = route_key(ui, key, editor_key);
    finish_key(ui, key, before, result)
}
pub(crate) fn key_without_editor(ui: &mut Ui, key: KeyEvent) -> Result<(Option<Command>, bool)> {
    let before = ui.edit_before();
    let mut deferred = false;
    let result = route_key(ui, key, |_, _| {
        deferred = true;
        Ok(None)
    });
    finish_key(ui, key, before, result).map(|command| (command, deferred))
}
fn finish_key(
    ui: &mut Ui,
    key: KeyEvent,
    before: Option<(framework::WindowId, framework::BufferId, String)>,
    result: Result<Option<Command>>,
) -> Result<Option<Command>> {
    if let Err(error) = &result {
        tracing::warn!(
            event = "tui_action_rejected",
            error_kind = error.kind(),
            modal_active = ui.desktop.modal().is_some(),
            "界面操作被拒绝"
        );
    }
    ui.edit_after(before);
    if ui.focused_editable()
        && matches!(
            key.code,
            KeyCode::Left
                | KeyCode::Right
                | KeyCode::Up
                | KeyCode::Down
                | KeyCode::Home
                | KeyCode::End
                | KeyCode::Backspace
                | KeyCode::Delete
                | KeyCode::Enter
                | KeyCode::Tab
                | KeyCode::Char(_)
        )
        && let Some(id) = ui.desktop.focused()
    {
        ui.desktop.viewport_mut(id).unwrap().follow = true;
    }
    result
}
fn route_key(
    ui: &mut Ui,
    key: KeyEvent,
    editor: impl FnOnce(&mut Ui, KeyEvent) -> Result<Option<Command>>,
) -> Result<Option<Command>> {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    if ctrl && key.code == KeyCode::Char('d') {
        ui.window_prefix = false;
        ui.quitting = true;
        return Ok(None);
    }
    if ui.window_prefix {
        ui.window_prefix = false;
        window_key(ui, key.code)?;
        return Ok(None);
    }
    if ctrl && key.code == KeyCode::Char('w') {
        ui.window_prefix = true;
        ui.message="窗口：v 左右分割 · s 上下分割 · w 焦点 · c 关闭 · f 浮动 · t 新Tab · n/p 切Tab · i 输入".into();
        return Ok(None);
    }
    if ui.focused_kind() == Some(BufferKind::Editor) && key.modifiers == KeyModifiers::NONE {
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
    if ctrl && key.code == KeyCode::Char('c') {
        if ui.focused_editable() && !ui.pane().editor.text.is_empty() {
            ui.pane().editor.take();
            return Ok(None);
        }
        if ui.focused_kind() == Some(BufferKind::Extension) {
            return Ok(None);
        }
        return Ok(ui.agent().map(|a| Command::CancelCurrent { agent: a.id }));
    }
    if key.code == KeyCode::Esc {
        if ui
            .desktop
            .focused()
            .and_then(|id| ui.desktop.window(id))
            .is_some_and(|w| matches!(w.mode, framework::WindowMode::Floating(_)))
        {
            ui.close_focused()?;
        }
        return Ok(None);
    }
    if key.modifiers == KeyModifiers::ALT {
        let view = match key.code {
            KeyCode::Char('1') => Some(View::Agents),
            KeyCode::Char('2') => Some(View::Tasks),
            KeyCode::Char('3') => Some(View::Inbox),
            KeyCode::Char('4') => Some(View::Components),
            _ => None,
        };
        if let Some(view) = view {
            ui.select_view(view)?;
            return Ok(None);
        }
    }
    if let KeyCode::F(index) = key.code {
        if (5..=9).contains(&index) {
            ui.open_detail(
                match index {
                    5 => BufferKind::Tools,
                    6 => BufferKind::Diff,
                    7 => BufferKind::Summary,
                    8 => BufferKind::Prompt,
                    _ => BufferKind::Palette,
                },
                false,
            )?;
        }
        return Ok(None);
    }
    if alt && matches!(key.code, KeyCode::Up | KeyCode::Down) {
        if ui.desktop.modal().is_some() {
            return Err(Error::InvalidTransition("请先处理或关闭模态窗口".into()));
        }
        ui.navigate_agent(if key.code == KeyCode::Up { -1 } else { 1 });
        return Ok(None);
    }
    let editable = ui
        .desktop
        .focused()
        .and_then(|id| ui.desktop.window(id))
        .and_then(|window| ui.desktop.buffer(window.buffer))
        .is_some_and(|buffer| buffer.content.pane.is_some());
    if !editable {
        return view_key(ui, key);
    }
    editor(ui, key)
}
fn window_key(ui: &mut Ui, key: KeyCode) -> Result<()> {
    match key {
        KeyCode::Char('v') => {
            ui.split_focused(framework::Axis::Horizontal)?;
        }
        KeyCode::Char('s') => {
            ui.split_focused(framework::Axis::Vertical)?;
        }
        KeyCode::Char('w') => ui.cycle_focus(1)?,
        KeyCode::Char('c') => ui.close_focused()?,
        KeyCode::Char('f') => ui.toggle_float()?,
        KeyCode::Char('t') => ui.new_tab()?,
        KeyCode::Char('n') => ui.cycle_tab(1)?,
        KeyCode::Char('p') => ui.cycle_tab(-1)?,
        KeyCode::Char('i') => ui.focus_editor()?,
        KeyCode::Char('m') => {
            ui.open_detail(BufferKind::Inbox, true)?;
        }
        _ => {}
    }
    Ok(())
}
fn view_key(ui: &mut Ui, key: KeyEvent) -> Result<Option<Command>> {
    if key
        .modifiers
        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
    {
        return Ok(None);
    }
    let kind = ui.focused_kind();
    if kind == Some(BufferKind::Extension)
        && matches!(key.code, KeyCode::Up | KeyCode::Down)
        && let Some(window) = ui.desktop.focused()
    {
        let buffer = ui
            .desktop
            .buffer(ui.desktop.window(window).unwrap().buffer)
            .unwrap();
        let length = buffer.content.items.len().max(buffer.content.pages.len());
        if length > 0 {
            let view = ui.desktop.viewport_mut(window).unwrap();
            view.selection = if key.code == KeyCode::Up {
                view.selection.saturating_sub(1)
            } else {
                (view.selection + 1).min(length - 1)
            };
            return Ok(None);
        }
    }
    if kind == Some(BufferKind::Palette) {
        return palette_key(ui, key);
    }
    if matches!(kind, Some(BufferKind::Tasks | BufferKind::Inbox))
        && matches!(key.code, KeyCode::Up | KeyCode::Down)
    {
        ui.navigate(if key.code == KeyCode::Up { -1 } else { 1 });
        return Ok(None);
    }
    if kind == Some(BufferKind::Inbox)
        && let KeyCode::Char(c @ ('y' | 'n')) = key.code
        && let Some(i) = ui.interaction()
        && matches!(i.kind, next_agent::InteractionKind::Approval { .. })
    {
        return Ok(Some(Command::Answer {
            interaction: i.id,
            answer: if c == 'y' { "allow" } else { "deny" }.into(),
        }));
    }
    if kind == Some(BufferKind::Tasks)
        && let Some(t) = ui.task()
    {
        let (task, revision) = (t.id, t.revision);
        match key.code {
            KeyCode::Char('a') => return Ok(Some(Command::Accept { task, revision })),
            KeyCode::Char('p') => return Ok(Some(Command::Pause { task, revision })),
            KeyCode::Char('r') => return Ok(Some(Command::Resume { task, revision })),
            KeyCode::Char('x') => {
                return Ok(Some(Command::Cancel {
                    task,
                    revision,
                    cascade: true,
                }));
            }
            _ => {}
        }
    }
    match key.code {
        KeyCode::Char('/') => {
            ui.focus_editor()?;
            ui.insert_text("/");
        }
        KeyCode::Char('i') => ui.focus_editor()?,
        KeyCode::PageUp => ui.scroll_focused(-10),
        KeyCode::PageDown => ui.scroll_focused(10),
        KeyCode::Up => {
            if kind == Some(BufferKind::Agents) {
                ui.navigate_agent(-1);
            } else {
                ui.scroll_focused(-1);
            }
        }
        KeyCode::Down => {
            if kind == Some(BufferKind::Agents) {
                ui.navigate_agent(1);
            } else {
                ui.scroll_focused(1);
            }
        }
        _ => {}
    }
    Ok(None)
}
fn editor_key(ui: &mut Ui, key: KeyEvent) -> Result<Option<Command>> {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    if ui.focused_kind() == Some(BufferKind::Extension) && key.code == KeyCode::Enter {
        ui.pane().editor.insert("\n");
        return Ok(None);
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
        KeyCode::PageUp => ui.scroll_focused(-10),
        KeyCode::PageDown => ui.scroll_focused(10),
        KeyCode::Tab => complete_file(ui),
        _ => {}
    }
    Ok(None)
}
fn complete_file(ui: &mut Ui) {
    let text = ui.pane().editor.text.clone();
    let Some(prefix) = text
        .split_whitespace()
        .last()
        .and_then(|w| w.strip_prefix('@'))
    else {
        return;
    };
    let Some(agent) = ui.agent() else {
        return;
    };
    let relative = std::path::Path::new(prefix);
    let parent = relative
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(std::path::Path::new("."));
    let Ok(path) = next_agent::resolve(&agent.workspace, &parent.to_string_lossy(), false) else {
        return;
    };
    let name = relative.file_name().unwrap_or_default().to_string_lossy();
    let Ok(entries) = std::fs::read_dir(path) else {
        return;
    };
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
    }
}
fn palette_key(ui: &mut Ui, key: KeyEvent) -> Result<Option<Command>> {
    let id = ui.desktop.focused().unwrap();
    let buffer = ui.desktop.window(id).unwrap().buffer;
    let query = ui.desktop.buffer(buffer).unwrap().content.query.clone();
    let matches = ui
        .commands
        .iter()
        .filter(|c| {
            format!("{} {}", c.name, c.description)
                .to_lowercase()
                .contains(&query.to_lowercase())
        })
        .collect::<Vec<_>>();
    match key.code {
        KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
            ui.desktop.buffer_mut(buffer).unwrap().content.query.push(c);
            ui.desktop.viewport_mut(id).unwrap().selection = 0;
        }
        KeyCode::Backspace => {
            ui.desktop.buffer_mut(buffer).unwrap().content.query.pop();
            ui.desktop.viewport_mut(id).unwrap().selection = 0;
        }
        KeyCode::Up | KeyCode::Down => {
            if !matches.is_empty() {
                let view = ui.desktop.viewport_mut(id).unwrap();
                view.selection = (view.selection as isize
                    + if key.code == KeyCode::Up { -1 } else { 1 })
                .rem_euclid(matches.len() as isize) as usize;
            }
        }
        KeyCode::Enter | KeyCode::Tab => {
            if let Some(command) =
                matches.get(ui.viewport().selection.min(matches.len().saturating_sub(1)))
            {
                let name = command.name.clone();
                ui.close_focused()?;
                ui.focus_editor()?;
                let before = ui.edit_before();
                let pane = ui.pane();
                pane.editor.text = format!("{name} ");
                pane.editor.cursor = pane.editor.text.len();
                ui.edit_after(before);
            }
        }
        KeyCode::PageUp => ui.scroll_focused(-10),
        KeyCode::PageDown => ui.scroll_focused(10),
        _ => {}
    }
    Ok(None)
}
