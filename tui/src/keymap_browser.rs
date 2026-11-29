//! Searchable directory generated from the compiled matcher, with stable row IDs.
use crate::keymap::{BindingEntry, BindingStatus, InputState};
use crate::render::content::ContentItem;
use crate::scene::text::{Line, Span, Style};
use crate::{Ui, interaction_messages as messages};
use magumu_agent::{Error, Result};

#[derive(Default)]
pub(crate) struct Browser {
    context: InputState,
    rows: Vec<BindingEntry>,
    query: String,
    detail: bool,
    buffer: Option<crate::framework::BufferId>,
}

impl Ui {
    pub(crate) fn open_keymap_browser(&mut self) -> Result<()> {
        self.reconcile_input();
        self.keymap_browser = Browser {
            context: self.input_state.clone(),
            ..Default::default()
        };
        self.help_lines(250, messages::KEYMAP_TITLE, vec![])?;
        let window = self
            .desktop
            .focused()
            .ok_or_else(|| Error::InvalidTransition("Keymap window missing".into()))?;
        let buffer = self.desktop.window(window).unwrap().buffer;
        self.desktop
            .update_buffer(buffer, |content| {
                content.keymap_key = Some("builtin.keymap".into());
            })
            .map_err(|e| Error::InvalidTransition(e.to_string()))?;
        self.keymap_browser.buffer = Some(buffer);
        self.refresh_keymap_browser();
        Ok(())
    }

    pub(crate) fn keymap_browser_action(
        &mut self,
        action: &str,
        args: &serde_json::Value,
    ) -> Result<()> {
        let Some(window) = self.desktop.focused() else {
            return Ok(());
        };
        let Some(buffer) = self.keymap_browser.buffer else {
            return Ok(());
        };
        if self
            .desktop
            .window(window)
            .is_none_or(|w| w.buffer != buffer)
        {
            return Err(Error::InvalidTransition(
                "Keymap action outside browser".into(),
            ));
        }
        match action {
            "keymap.insert" => {
                let text = args
                    .get("text")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| Error::InvalidArguments("keymap.insert.text".into()))?;
                self.keymap_browser.query.push_str(text);
                self.keymap_browser.detail = false;
            }
            "keymap.backspace" => {
                self.keymap_browser.query.pop();
            }
            "keymap.details" => {
                self.keymap_browser.detail = !self.keymap_browser.detail;
            }
            "keymap.back" if self.keymap_browser.detail => {
                self.keymap_browser.detail = false;
            }
            "keymap.back" => {
                self.close_focused()?;
                return Ok(());
            }
            _ => return Err(Error::InvalidArguments("Unknown Keymap action".into())),
        }
        self.refresh_keymap_browser();
        Ok(())
    }

    pub(crate) fn refresh_keymap_browser(&mut self) {
        let Some(buffer) = self.keymap_browser.buffer else {
            return;
        };
        let Some(window) = self
            .desktop
            .windows()
            .find(|w| w.buffer == buffer)
            .map(|w| w.id)
        else {
            return;
        };
        let selected = self.desktop.window(window).unwrap().viewport.selection;
        let anchor = self
            .keymap_browser
            .rows
            .get(selected)
            .map(|r| r.identity.clone());
        let query = self.keymap_browser.query.to_lowercase();
        let rows = self
            .keymaps
            .binding_entries(&self.keymap_browser.context)
            .into_iter()
            .map(|mut row| {
                if matches!(row.status, BindingStatus::Active)
                    && matches!(row.binding.target(), Ok(crate::keymap::Target::Action(ref name,_))
                        if self.unavailable_actions.contains_key(name))
                {
                    row.status = BindingStatus::Unavailable;
                }
                row
            })
            .filter(|row| row_text(row).to_lowercase().contains(&query))
            .collect::<Vec<_>>();
        let selected = anchor
            .as_ref()
            .and_then(|a| rows.iter().position(|row| &row.identity == a))
            .unwrap_or(selected.min(rows.len().saturating_sub(1)));
        if let Some(buffer) = self.desktop.buffer_mut(buffer) {
            buffer.title = messages::keymap_title(&self.keymap_browser.query, rows.len());
        }
        let mut lines = vec![
            Line::from(vec![
                Span::styled(
                    format!("{}: ", messages::KEYMAP_SEARCH),
                    Style::group("ui.accent"),
                ),
                Span::raw(self.keymap_browser.query.clone()),
            ]),
            Line::from(messages::KEYMAP_DETAILS),
        ];
        let items = if self.keymap_browser.detail {
            if let Some(row) = rows.get(selected) {
                lines.extend(detail(row));
            }
            vec![]
        } else {
            rows.iter()
                .map(|row| {
                    ContentItem::new(row_text(row)).style(Style::group(
                        if matches!(row.status, BindingStatus::Active) {
                            "ui.accent"
                        } else {
                            "ui.muted"
                        },
                    ))
                })
                .collect::<Vec<_>>()
        };
        self.keymap_browser.rows = rows;
        if let Ok(view) = self.desktop.viewport_mut(window) {
            view.selection = selected;
            view.follow = false;
        }
        if self.desktop.buffer(buffer).is_some_and(|b| {
            b.content.lines != lines
                || b.content
                    .items
                    .iter()
                    .map(|i| &i.text)
                    .ne(items.iter().map(|i| &i.text))
        }) {
            let _ = self.desktop.update_buffer(buffer, |content| {
                content.lines = lines;
                content.items = items.into_iter().collect();
            });
        }
    }
}

fn status(row: &BindingEntry) -> String {
    match &row.status {
        BindingStatus::Active => messages::KEYMAP_ACTIVE.into(),
        BindingStatus::Inactive => messages::KEYMAP_INACTIVE.into(),
        BindingStatus::Unbound => messages::KEYMAP_UNBOUND.into(),
        BindingStatus::Unavailable => messages::KEYMAP_UNAVAILABLE.into(),
        BindingStatus::Shadowed(layer) => messages::shadowed(layer),
    }
}
fn row_text(row: &BindingEntry) -> String {
    format!(
        "[{}] {} → {}\n{}: {} · {} · {}: {}",
        row.layer,
        row.binding.keys.join(" "),
        label(row),
        messages::KEYMAP_SOURCE,
        row.binding.origin,
        status(row),
        messages::KEYMAP_SCOPE,
        row.layer
    )
}
fn label(row: &BindingEntry) -> String {
    use crate::keymap::Target;
    let target = match row.binding.target() {
        Ok(Target::Action(name, _)) => name,
        Ok(Target::Hydra(name)) => format!("Hydra: {name}"),
        Ok(Target::Mode(name)) => format!("Mode: {name}"),
        Ok(Target::Unbind) => messages::KEYMAP_UNBOUND.into(),
        Ok(Target::Consume) => "consume".into(),
        Err(error) => error.to_string(),
    };
    if row.binding.hint.is_empty() {
        target
    } else {
        format!("{} · {target}", row.binding.hint)
    }
}
fn detail(row: &BindingEntry) -> Vec<Line<'static>> {
    let mut lines = row_text(row)
        .lines()
        .map(|s| Line::from(s.to_owned()))
        .collect::<Vec<_>>();
    lines.push(Line::from(format!("mode/when: {:?}", row.binding.when)));
    lines.push(Line::from(format!("action: {:?}", row.binding.target())));
    if let Ok(json) = serde_json::to_string_pretty(&row.binding) {
        lines.extend(json.lines().map(|s| Line::from(s.to_owned())));
    }
    lines
}
