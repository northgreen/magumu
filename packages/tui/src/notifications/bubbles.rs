//! 右上角通知气泡的原有几何、绘制与导航命中。
use super::{DesktopStatus, Level};
use crate::Ui;

impl Ui {
    pub(super) fn notification_rect(&self) -> ratatui::layout::Rect {
        use ratatui::layout::{Margin, Rect};
        let area = self.last_area.inner(Margin::new(1, 1));
        let extra = usize::from(matches!(
            self.desktop_notification_status(),
            DesktopStatus::Unavailable(_)
        ));
        let count = self.notifications.visible().count().min(3) + extra;
        if count == 0 || area.width < 4 || area.height < 3 {
            return Rect::default();
        }
        let width = area.width.min(44);
        let height = (count as u16 + 2).min(area.height);
        Rect::new(area.right().saturating_sub(width), area.y, width, height)
    }
    pub(crate) fn notification_click(&mut self, x: u16, y: u16) -> bool {
        // 边框只展示，点击内容行才导航到对应通知。
        let rect =
            ratatui::widgets::Block::bordered().inner(self.notification_rect());
        if !rect.contains((x, y).into()) || self.desktop.modal().is_some() {
            return false;
        }
        let index = (y - rect.y) as usize;
        let Some(entry) = self.notifications.visible().rev().take(3).nth(index)
        else {
            return false;
        };
        let target = entry.target;
        if let Err(error) = self.open_notification(target) {
            self.notify(Level::Error, error.to_string());
        }
        true
    }
    pub(crate) fn render_notifications(&self, frame: &mut ratatui::Frame) {
        use ratatui::widgets::{Block, BorderType, Clear, Padding, Paragraph};
        if self.desktop.modal().is_some() {
            return;
        }
        let area = self.notification_rect();
        if area.is_empty() {
            return;
        }
        let theme = crate::render::theme(self);
        let mut text = self
            .notifications
            .visible()
            .rev()
            .take(3)
            .map(|entry| {
                let level = match entry.level {
                    Level::Debug => "调试",
                    Level::Info => "提示",
                    Level::Warning => "警告",
                    Level::Error => "错误",
                };
                ratatui::text::Line::raw(format!("● {level}：{}", entry.label))
            })
            .collect::<Vec<_>>();
        if let DesktopStatus::Unavailable(_) =
            self.desktop_notification_status()
        {
            text.push(ratatui::text::Line::raw(
                "● 警告：桌面通知服务不可用；TUI 提醒继续",
            ));
        }
        frame.render_widget(Clear, area);
        frame.render_widget(
            Paragraph::new(text).block(
                Block::bordered()
                    .border_type(BorderType::Rounded)
                    .border_style(theme.style("ui.accent"))
                    .style(theme.style("ui.surface"))
                    .padding(Padding::horizontal(1)),
            ),
            area,
        );
    }
}
