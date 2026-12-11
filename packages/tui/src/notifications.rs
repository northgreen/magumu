//! 有界提醒投影；消息身份来自业务，导航只打开原会话与确认页。
mod bubbles;
mod history;
mod platform;
use crate::{Ui, View};
pub use history::{Level, Notification};
use magumu_session_api::{Error, Id, Snapshot};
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
    history_id: u64,
    target: Target,
    level: Level,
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
    history: history::History,
    serial: u64,
    platform: platform::Platform,
    last_status: Option<DesktopStatus>,
    last_visible: usize,
    last_history_revision: u64,
}
impl Notifications {
    pub(crate) fn shutdown(
        &mut self,
    ) -> impl std::future::Future<Output = ()> + use<> {
        use crate::configuration::DesktopNotificationPolicy::Never;
        self.platform.configure(Never);
        let platform = std::mem::take(&mut self.platform);
        self.platform.configure(Never);
        platform.shutdown()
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
        let level = if phase == Phase::Failed {
            Level::Error
        } else {
            Level::Info
        };
        self.publish(level, label, Some(target), phase);
    }
    fn publish(
        &mut self,
        level: Level,
        message: String,
        target: Option<Target>,
        phase: Phase,
    ) {
        let label = history::clean(&message);
        if target.is_none()
            && self.history.messages.back().is_some_and(|record| {
                record.target.is_none()
                    && record.level == level
                    && record.message == label
            })
        {
            return;
        }
        if level == Level::Debug {
            self.history.push(level, label, target);
            return;
        }
        if let Some(index) = self
            .entries
            .iter()
            .position(|e| target.is_some_and(|target| e.target == target))
        {
            if self.entries[index].phase == phase {
                let entry = &mut self.entries[index];
                if !self.history.update(entry.history_id, level, &label) {
                    entry.history_id =
                        self.history.push(level, label.clone(), target);
                }
                entry.level = level;
                entry.label = label;
                return;
            }
            self.entries.remove(index);
        }
        let history_id = self.history.push(level, label.clone(), target);
        let target = target.unwrap_or(Target::Action(history_id));
        if self.entries.len() == CAPACITY
            && let Some(entry) = self.entries.pop_front()
        {
            self.platform.close(entry.target);
        }
        self.platform.send(target, &label);
        self.entries.push_back(Entry {
            history_id,
            target,
            level,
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
            if run.state == magumu_session_api::RunState::Failed {
                if old.runs.get(&run.id).is_none_or(|r| {
                    r.state != magumu_session_api::RunState::Failed
                }) {
                    self.push_phase(
                        Target::Message(run.agent, run.id),
                        format!(
                            "会话 #{} · 执行失败 #{}：{}",
                            run.agent,
                            run.id,
                            run.error
                                .as_ref()
                                .map(ToString::to_string)
                                .unwrap_or_else(|| "执行失败".into()),
                        ),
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
    pub(crate) fn input_overload_target(&mut self) -> Target {
        // 过载属于独立队列状态，不核销仍在等待的动作失败提醒。
        Target::Action(self.notifications.history.next_id())
    }
    /// 设置操作系统通知策略，保持已有气泡与历史。
    pub fn configure_notifications(
        &mut self,
        settings: crate::configuration::NotificationSettings,
    ) {
        self.notifications.platform.configure(settings.desktop);
    }
    /// 接收应用终端焦点变化；后台投递读取同一实时状态。
    pub(crate) fn terminal_focus_changed(&mut self, focused: bool) {
        self.notifications.platform.set_focused(focused);
    }
    /// 发布通知并更新最近诊断镜像；调试等级仅进入内存消息列表。
    pub fn notify(&mut self, level: Level, message: impl Into<String>) {
        self.publish_notification(level, message.into(), None);
    }
    /// 发布具有业务导航来源的通知，同来源同阶段复用原提醒。
    pub fn notify_target(
        &mut self,
        level: Level,
        message: impl Into<String>,
        target: Target,
    ) {
        self.publish_notification(level, message.into(), Some(target));
    }
    fn publish_notification(
        &mut self,
        level: Level,
        message: String,
        target: Option<Target>,
    ) {
        self.message = history::clean(&message);
        self.notifications
            .publish(level, message, target, Phase::Single);
        self.refresh_messages_buffer();
    }
    /// 按插入顺序读取有界内存历史，最新记录位于队尾。
    pub fn notification_messages(&self) -> &VecDeque<Notification> {
        &self.notifications.history.messages
    }
    /// 历史插入、淘汰或正文更新时变化，用于列表缓存刷新。
    pub fn notification_messages_revision(&self) -> u64 {
        self.notifications.history.revision
    }
    /// 用于同次动作调用链的提醒核销，避免包装层再次发送失败消息。
    pub(crate) fn failure_notification_revision(&self) -> u64 {
        self.notifications.serial
    }
    /// 统一 Action 失败入口；调用者继续返回原错误，草稿及焦点保持原状。
    pub fn notify_action_failure(&mut self, action: &str, error: &Error) {
        self.notifications.serial = self.notifications.serial.wrapping_add(1);
        let target = Target::Action(self.notifications.history.next_id());
        self.notify_target(
            Level::Error,
            format!("动作失败：{action} [{}]：{error}", error.kind()),
            target,
        );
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
        self.refresh_messages_buffer();
    }
    pub(crate) fn poll_notifications(&mut self) -> bool {
        let status = self.desktop_notification_status();
        let mut changed =
            self.notifications.last_status.as_ref() != Some(&status);
        self.notifications.last_status = Some(status);
        let revision = self.notification_messages_revision();
        if self.notifications.last_history_revision != revision {
            self.refresh_messages_buffer();
        }
        changed |= self.notifications.last_history_revision != revision;
        self.notifications.last_history_revision = revision;
        let visible = self.notifications.visible().count();
        changed |= self.notifications.last_visible != visible;
        self.notifications.last_visible = visible;
        while let Some(target) = self.notifications.platform.activation() {
            changed = true;
            if let Err(error) = self.open_notification(target) {
                self.notify(Level::Error, error.to_string());
            }
        }
        changed
    }
    fn open_notification(
        &mut self,
        target: Target,
    ) -> magumu_session_api::Result<()> {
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
}
