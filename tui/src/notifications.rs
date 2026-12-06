//! 有界提醒投影；消息身份来自业务，导航只打开原会话与确认页。
mod platform;
use crate::{Ui, View};
use magumu_orchestration::{Error, Id, Snapshot};
use std::collections::VecDeque;

const CAPACITY: usize = 32;
const BUBBLE_LIFETIME: std::time::Duration = std::time::Duration::from_secs(8);
/// 通知的稳定来源，授权身份始终使用原请求 ID。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Target {
    /// 一次模型消息，目前业务以 Run 身份表示累计正文。
    Message(Id, Id),
    /// 收件人的邮件身份。
    Mail(Id, Id),
    /// 原授权或问题请求。
    Request(Id),
    /// 一次本地动作失败。
    Action(u64),
}
struct Entry {
    target: Target,
    label: String,
    phase: Phase,
    visible_until: std::time::Instant,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Single,
    Body(usize),
    Failed,
}
/// 桌面投递状态；服务缺席时保留具体诊断。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DesktopStatus {
    /// 尚未发送。
    Idle,
    /// 通知已交给平台服务。
    Delivered,
    /// 平台服务或命令缺席。
    Unavailable(String),
}
#[derive(Default)]
pub(crate) struct Notifications {
    entries: VecDeque<Entry>,
    serial: u64,
    platform: platform::Platform,
    last_status: Option<DesktopStatus>,
    last_visible: usize,
}
impl Notifications {
    pub(crate) async fn shutdown(self) {
        self.platform.shutdown().await;
    }
    fn push(&mut self, target: Target, label: String) {
        self.push_phase(target, label, Phase::Single);
    }
    fn visible(&self) -> impl DoubleEndedIterator<Item = &Entry> {
        let now = std::time::Instant::now();
        self.entries
            .iter()
            .filter(move |entry| entry.visible_until > now)
    }
    fn push_phase(&mut self, target: Target, label: String, phase: Phase) {
        if let Some(index) =
            self.entries.iter().position(|e| e.target == target)
        {
            if self.entries[index].phase == phase {
                self.entries[index].label = label;
                return;
            }
            self.entries.remove(index);
        }
        if self.entries.len() == CAPACITY
            && let Some(entry) = self.entries.pop_front()
        {
            self.platform.close(entry.target);
        }
        self.platform.send(target, &label);
        self.entries.push_back(Entry {
            target,
            label,
            phase,
            visible_until: std::time::Instant::now() + BUBBLE_LIFETIME,
        });
    }
    pub(crate) fn snapshot(&mut self, old: &Snapshot, new: &Snapshot) {
        let expired =
            self.entries
                .iter()
                .filter_map(|entry| match entry.target {
                    Target::Request(id)
                        if new.interactions.get(&id).is_none_or(|i| {
                            i.expired || i.answer.is_some()
                        }) =>
                    {
                        Some(entry.target)
                    }
                    _ => None,
                })
                .collect::<Vec<_>>();
        for target in expired {
            self.platform.close(target);
        }
        self.entries.retain(|entry| match entry.target {
            Target::Request(id) => new
                .interactions
                .get(&id)
                .is_some_and(|i| !i.expired && i.answer.is_none()),
            _ => true,
        });
        for run in new.runs.values() {
            if run.state == magumu_orchestration::RunState::Failed {
                if old.runs.get(&run.id).is_none_or(|r| {
                    r.state != magumu_orchestration::RunState::Failed
                }) {
                    self.push_phase(
                        Target::Message(run.agent, run.id),
                        format!("会话 #{} · 执行失败 #{}", run.agent, run.id),
                        Phase::Failed,
                    );
                }
                continue;
            }
            if !run.text.is_empty()
                && old
                    .runs
                    .get(&run.id)
                    .is_none_or(|r| r.text != run.text || r.steps != run.steps)
            {
                self.push_phase(
                    Target::Message(run.agent, run.id),
                    format!("会话 #{} · 消息 #{}", run.agent, run.id),
                    Phase::Body(run.steps),
                );
            }
        }
        for mail in &new.mail {
            if !old.mail.iter().any(|m| m.id == mail.id) {
                self.push(
                    Target::Mail(mail.to, mail.id),
                    format!("会话 #{} · 新邮件 #{}", mail.to, mail.id),
                );
            }
        }
        for request in new.interactions.values() {
            if !request.expired
                && request.answer.is_none()
                && old
                    .interactions
                    .get(&request.id)
                    .is_none_or(|i| i.expired || i.answer.is_some())
            {
                self.push(
                    Target::Request(request.id),
                    format!("待确认请求 #{}", request.id),
                );
            }
        }
    }
}

#[cfg(test)]
mod tests;
impl Ui {
    /// 用于同次动作调用链的提醒核销，避免包装层再次发送失败消息。
    pub(crate) fn failure_notification_revision(&self) -> u64 {
        self.notifications.serial
    }
    /// 统一 Action 失败入口；调用者继续返回原错误，草稿及焦点保持原状。
    pub fn notify_action_failure(&mut self, action: &str, error: &Error) {
        self.message = format!("动作失败 [{}]：{error}", error.kind());
        self.notifications.serial = self.notifications.serial.wrapping_add(1);
        let target = Target::Action(self.notifications.serial);
        let action = action
            .chars()
            .filter(|c| !c.is_control())
            .take(80)
            .collect::<String>();
        self.notifications
            .push(target, format!("动作失败：{action}"));
    }
    /// 读取可观察的平台状态；错误诊断只含后端信息。
    pub fn desktop_notification_status(&self) -> DesktopStatus {
        self.notifications.platform.status()
    }
    pub(crate) fn notify_stream_message(&mut self, agent: Id, run: Id) {
        let Some(execution) = self.snapshot.runs.get(&run) else {
            return;
        };
        let steps = execution.steps;
        self.notifications.push_phase(
            Target::Message(agent, run),
            format!("会话 #{agent} · 消息 #{run}"),
            Phase::Body(steps),
        );
    }
    pub(crate) fn poll_notifications(&mut self) -> bool {
        let status = self.desktop_notification_status();
        let mut changed =
            self.notifications.last_status.as_ref() != Some(&status);
        self.notifications.last_status = Some(status);
        let visible = self.notifications.visible().count();
        changed |= self.notifications.last_visible != visible;
        self.notifications.last_visible = visible;
        while let Some(target) = self.notifications.platform.activation() {
            changed = true;
            if let Err(error) = self.open_notification(target) {
                self.message = error.to_string();
            }
        }
        changed
    }
    fn open_notification(
        &mut self,
        target: Target,
    ) -> magumu_orchestration::Result<()> {
        match target {
            Target::Message(agent, _) | Target::Mail(agent, _) => {
                let index = self
                    .snapshot
                    .agents
                    .keys()
                    .position(|id| *id == agent)
                    .ok_or_else(|| Error::Unknown(format!("会话 #{agent}")))?;
                self.select_view(View::Agents)?;
                let current = self
                    .focused_agent()
                    .and_then(|id| {
                        self.snapshot.agents.keys().position(|key| *key == id)
                    })
                    .unwrap_or(self.selected_agent);
                self.navigate_agent(index as isize - current as isize);
            }
            Target::Request(id) => {
                let index = self
                    .snapshot
                    .interactions
                    .values()
                    .filter(|i| !i.expired && i.answer.is_none())
                    .position(|i| i.id == id)
                    .ok_or_else(|| {
                        Error::Unknown(format!("请求 #{id} 已结束"))
                    })?;
                self.select_view(View::Inbox)?;
                self.selected_interaction = index;
                let window = self
                    .default_view_window
                    .expect("select_view resolved the default window");
                self.desktop
                    .viewport_mut(window)
                    .expect("select_view bound the default window")
                    .selection = index;
            }
            Target::Action(_) => {}
        }
        Ok(())
    }
    fn notification_rect(&self) -> ratatui::layout::Rect {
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
            self.message = error.to_string();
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
            .map(|e| ratatui::text::Line::raw(format!("● {}", e.label)))
            .collect::<Vec<_>>();
        if let DesktopStatus::Unavailable(_) =
            self.desktop_notification_status()
        {
            text.push(ratatui::text::Line::raw(
                "● 桌面通知服务不可用；TUI 提醒继续",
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
