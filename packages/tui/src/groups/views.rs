//! 按群身份构造消息与列表，刷新仅提交变化行。
use super::*;
use crate::scene::text::Line;
use magumu_session_api::collaboration::{DeliveryState, Principal};
impl Ui {
    pub(super) fn group_lines(
        &self,
        page: &Page,
    ) -> Option<Vec<Line<'static>>> {
        let rows: Vec<String> = match page {
            Page::List(name) => std::iter::once(
                "群列表 · ↑↓选择 Enter打开 · n创建 · Esc返回".into(),
            )
            .chain(self.group_list_ids(name.as_deref()).iter().map(|id| {
                match self.group(*id) {
                    Ok(g) => format!(
                        "#{} {} · {}成员 · {} · r{}",
                        g.id,
                        g.name,
                        g.members.len(),
                        if g.paused { "暂停" } else { "运行" },
                        g.revision
                    ),
                    Err(error) => error.to_string(),
                }
            }))
            .collect(),
            Page::Messages(id) => self.group_message_lines(*id, None),
            Page::Summary(buffer) => self
                .groups
                .pages
                .get(buffer)
                .and_then(|page| match page {
                    Page::Form(form) => Some(form.lines(self)),
                    _ => None,
                })
                .unwrap_or_default(),
            _ => return None,
        };
        Some(rows.into_iter().map(Line::from).collect())
    }
    pub(crate) fn group_window_lines(
        &self,
        window: WindowId,
    ) -> Option<Vec<Line<'static>>> {
        let window = self.desktop.window(window)?;
        let Page::Messages(id) = self.groups.pages.get(&window.buffer)? else {
            return None;
        };
        Some(
            self.group_message_lines(*id, Some(window.viewport.selection))
                .into_iter()
                .map(Line::from)
                .collect(),
        )
    }
    fn group_message_lines(
        &self,
        id: Id,
        selection: Option<usize>,
    ) -> Vec<String> {
        let group = match self.group(id) {
            Ok(group) => group,
            Err(error) => return vec![format!("{error} · 草稿保留")],
        };
        let mut lines = vec![
            format!("状态：{}", self.message),
            format!(
                "{} #{} · r{} · {}",
                group.name,
                id,
                group.revision,
                if group.paused {
                    "已暂停"
                } else {
                    "运行中"
                }
            ),
            "↑↓选消息 · i输入 · r回复 · t建任务 · m成员 · p暂停 · e改名".into(),
            "a自动角色 · @提及 · o路由 · b重试投递 · T关联任务 · g成员集合 · n新群".into(),
        ];
        for (index, message) in self
            .snapshot
            .collaboration
            .messages
            .iter()
            .filter(|message| message.group == id)
            .enumerate()
        {
            let author = match message.author {
                Principal::User => "用户".into(),
                Principal::Agent { agent, .. } => self
                    .snapshot
                    .agents
                    .get(&agent)
                    .map(|a| format!("{} #{}", a.name, agent))
                    .unwrap_or_else(|| format!("Agent #{agent}")),
            };
            let reply = message
                .reply_to
                .map_or_else(|| "无".into(), |id| format!("#{id}"));
            lines.push(format!(
                "{} #{} · {} · 回复 {reply}",
                if selection == Some(index) { "▶" } else { " " },
                message.id,
                author,
            ));
            lines.extend(message.text.lines().map(str::to_owned));
            if !message.blocks.is_empty() {
                lines.push(format!("附件：{}项", message.blocks.len()));
            }
            lines.push(
                message
                    .deliveries
                    .iter()
                    .map(|delivery| {
                        let state = match &delivery.state {
                            DeliveryState::Queued => "排队".into(),
                            DeliveryState::Inserted { .. } => "已插入".into(),
                            DeliveryState::Processed { .. } => "已处理".into(),
                            DeliveryState::Blocked { reason } => {
                                format!("受阻：{}", block_reason_label(reason))
                            }
                        };
                        format!("#{} {state}", delivery.agent)
                    })
                    .collect::<Vec<_>>()
                    .join(" · "),
            );
            lines.extend(self.group_task_lines(id, message.id));
            lines.push(String::new());
        }
        lines
    }
    /// 群消息只投影原Task事实，状态更新与工作会话读取同一快照。
    fn group_task_lines(&self, group: Id, source: Id) -> Vec<String> {
        let mut lines = Vec::new();
        for link in self
            .snapshot
            .collaboration
            .tasks
            .iter()
            .filter(|link| link.group == group && link.source == source)
        {
            let Some(task) = self.snapshot.tasks.get(&link.task) else {
                lines.push(format!("任务 #{} · 任务记录缺失", link.task));
                continue;
            };
            let agent = |id: Id| {
                self.snapshot
                    .agents
                    .get(&id)
                    .map(|agent| format!("{} #{id}", agent.name))
                    .unwrap_or_else(|| format!("Agent #{id}"))
            };
            lines.push(format!(
                "任务 #{} · {} · {} · r{}",
                task.id,
                task.title,
                crate::task_graph::state(&task.state),
                task.revision
            ));
            lines.push(format!(
                "执行者：{} · 审查者：{}",
                task.assigned.map(&agent).unwrap_or_else(|| "待分配".into()),
                link.reviewer
                    .map(agent)
                    .unwrap_or_else(|| "人工验收".into())
            ));
            lines.push(format!("验收：{}", task.acceptance));
        }
        lines
    }
    pub(crate) fn group_selected(&self, group: Id) -> Result<Id> {
        let selected = self
            .desktop
            .focused()
            .and_then(|w| self.desktop.window(w))
            .map_or(0, |w| w.viewport.selection);
        self.snapshot
            .collaboration
            .messages
            .iter()
            .filter(|m| m.group == group)
            .nth(selected)
            .map(|m| m.id)
            .ok_or_else(|| failure("请选择群消息"))
    }
    pub(crate) fn group_context(&self) -> Result<Id> {
        match self.group_page() {
            Some(Page::Messages(id) | Page::Composer(id)) => Ok(*id),
            _ => Err(failure("请先打开群窗口")),
        }
    }
    pub(crate) fn group_focus_input(&mut self, group: Id) -> Result<()> {
        let tab = self
            .desktop
            .active_tab()
            .ok_or_else(|| failure("Tab已关闭"))?;
        let window = self
            .desktop
            .windows()
            .find(|w| {
                self.desktop.member(tab, w.id).is_some()
                    && matches!(self.groups.pages.get(&w.buffer),
                    Some(Page::Composer(id)) if *id == group)
            })
            .map(|w| w.id)
            .ok_or_else(|| failure("群输入窗口已关闭"))?;
        self.focus_window(window)
    }
}

fn block_reason_label(
    reason: &magumu_session_api::collaboration::DeliveryBlock,
) -> &'static str {
    use magumu_session_api::collaboration::DeliveryBlock;
    match reason {
        DeliveryBlock::Removed => "成员已移除",
        DeliveryBlock::Disabled => "Agent 已禁用",
        DeliveryBlock::SessionChanged => "会话已切换",
        DeliveryBlock::Budget => "预算耗尽",
        DeliveryBlock::Paused => "群组已暂停",
    }
}
