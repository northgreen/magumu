//! 消息历史只读列表；独立共享Buffer沿用帮助浮窗及逐窗口滚动。
use crate::{Ui, notifications::Level, scene::text::Line};
use magumu_session_api::Result;

const BUFFER_KEY: u8 = 254;

impl Ui {
    pub(crate) fn open_messages(&mut self) -> Result<()> {
        self.help_lines(BUFFER_KEY, "MESSAGES", self.message_lines())
    }

    /// 历史更新后同步替换已打开列表，保留窗口、焦点与阅读位置。
    pub(crate) fn refresh_messages_buffer(&mut self) {
        let Some(buffer) = self.shared_buffers.get(&BUFFER_KEY).copied() else {
            return;
        };
        if self.desktop.buffer(buffer).is_none() {
            return;
        }
        let lines = self.message_lines();
        if self.desktop.buffer(buffer).unwrap().content.lines == lines {
            return;
        }
        self.desktop
            .update_buffer(buffer, |content| content.lines = lines)
            .expect("已存在的消息Buffer在同步更新期间保持有效");
    }

    fn message_lines(&self) -> Vec<Line<'static>> {
        let mut lines = Vec::new();
        for notification in self.notification_messages() {
            let level = match notification.level {
                Level::Debug => "Debug",
                Level::Info => "Info",
                Level::Warning => "Warning",
                Level::Error => "Error",
            };
            let mut body = notification.message.split('\n');
            lines.push(Line::from(format!(
                "#{} {level} · {}",
                notification.id,
                body.next().unwrap_or_default(),
            )));
            lines.extend(body.map(|line| Line::from(line.to_owned())));
        }
        if lines.is_empty() {
            lines.push(Line::from("暂无消息"));
        }
        lines
    }
}

#[cfg(test)]
mod tests;
