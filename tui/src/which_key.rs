//! 非焦点提示窗口；生命周期跟随权威输入状态。
use crate::scene::text::{Line, Span, Style};
use crate::{Ui, framework::*, interaction_messages as messages};

#[derive(Default)]
pub(crate) struct Hint {
    pub enabled_override: Option<bool>,
    pub window: Option<WindowId>,
    buffer: Option<BufferId>,
    signature: String,
    pub scroll: usize,
}

impl Ui {
    pub(crate) fn which_key_enabled(&self) -> bool {
        self.which_key.enabled_override.unwrap_or(
            self.keymaps.config.which_key.unwrap_or_default().enabled,
        )
    }

    pub(crate) fn which_key_timer_active(&self) -> bool {
        self.which_key_enabled()
            && self.input_state.hint_started().is_some()
            && self.which_key.window.is_none()
            && !self
                .keymaps
                .continuations_available(
                    &self.input_state,
                    &self.unavailable_actions,
                )
                .is_empty()
    }

    pub(crate) fn sync_which_key(&mut self) {
        let settings = self.keymaps.config.which_key.unwrap_or_default();
        let rows = self.keymaps.continuations_available(
            &self.input_state,
            &self.unavailable_actions,
        );
        if !self.which_key_enabled()
            || rows.is_empty()
            || !self.keymaps.hint_due(&self.input_state, settings.delay_ms)
        {
            self.close_which_key();
            return;
        }
        let Some(tab) = self.desktop.active_tab() else {
            return;
        };
        let signature = format!(
            "{}:{:?}:{:?}",
            self.input_state.generation(),
            self.input_state.pending,
            self.input_state.hydra
        );
        if self.which_key.signature != signature {
            self.which_key.scroll = 0;
            self.which_key.signature = signature;
        }
        let capacity = settings.height.saturating_sub(4) as usize;
        self.which_key.scroll = self
            .which_key
            .scroll
            .min(rows.len().saturating_sub(capacity));
        let mut lines = vec![];
        for row in rows.iter().skip(self.which_key.scroll).take(capacity) {
            let label = if row.group {
                messages::group_count(&self.translation, row.available)
            } else {
                row.label.clone()
            };
            let mut line = Line::from(vec![
                Span::styled(
                    format!("{} → ", row.key),
                    Style::group("ui.accent"),
                ),
                Span::styled(label, Style::group("ui.text")),
            ]);
            line.overflow = crate::scene::Overflow::Clip;
            lines.push(line);
        }
        lines.push(Line::from(format!(
            "{}/{}",
            self.which_key.scroll + 1,
            rows.len()
        )));
        lines.push(Line::from(vec![Span::styled(
            self.translation.label(messages::WHICH_KEY_FOOTER),
            Style::group("ui.muted"),
        )]));
        let buffer = match self
            .which_key
            .buffer
            .filter(|id| self.desktop.buffer(*id).is_some())
        {
            Some(buffer) => buffer,
            None => {
                let buffer = self.desktop.create_buffer(
                    self.translation.label(messages::WHICH_KEY_TITLE),
                    crate::AppBuffer::extension(),
                );
                self.which_key.buffer = Some(buffer);
                buffer
            }
        };
        let changed = self
            .desktop
            .buffer(buffer)
            .is_some_and(|b| b.content.lines != lines);
        if let Some(buffer) = self.desktop.buffer_mut(buffer) {
            buffer.title = self.translation.label(messages::WHICH_KEY_TITLE);
        }
        if changed {
            let _ = self
                .desktop
                .update_buffer(buffer, |content| content.lines = lines);
        }
        let placement = FloatPlacement {
            anchor: Anchor::Tab,
            align: Align::BottomRight,
            width: Dimension::Cells(settings.width),
            height: Dimension::Cells(
                settings.height.min((rows.len() + 4) as u16),
            ),
            layer: 200,
            ..Default::default()
        };
        let live = self
            .which_key
            .window
            .filter(|id| self.desktop.member(tab, *id).is_some());
        if let Some(window) = live {
            let _ = self.desktop.set_float(window, placement);
        } else {
            self.close_which_key();
            self.which_key.window =
                self.desktop.open_float(tab, buffer, placement, false).ok();
        }
    }

    pub(crate) fn close_which_key(&mut self) {
        if let Some(window) = self.which_key.window.take() {
            let _ = self.desktop.close_window(window);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn deadline_keeps_one_wakeup_until_the_hint_is_actually_published() {
        let mut ui = Ui::new(magumu_orchestration::Snapshot::default());
        ui.configure_keymap(
            serde_json::from_value(
                serde_json::json!({"which_key":{"delay_ms":0}}),
            )
            .unwrap(),
        )
        .unwrap();
        crate::key_action(&mut ui, crate::keymap::parse_key("Ctrl+w").unwrap())
            .unwrap();
        assert!(ui.which_key_timer_active());
        crate::prepare(&mut ui, ratatui::layout::Rect::new(0, 0, 120, 35));
        assert!(!ui.which_key_timer_active());
        crate::key_action(&mut ui, crate::keymap::parse_key("Esc").unwrap())
            .unwrap();
        ui.command("/which-key off".into()).unwrap();
        crate::key_action(&mut ui, crate::keymap::parse_key("Ctrl+w").unwrap())
            .unwrap();
        assert!(!ui.which_key_timer_active());
    }
}
