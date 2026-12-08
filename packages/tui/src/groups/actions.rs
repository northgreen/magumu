//! 群动作只消费结构化页面状态，按键映射归全局Keymap。
use super::*;
use crate::actions::Outcome;
use magumu_session_api::{Command, collaboration::Action};
impl Ui {
    pub(crate) fn group_action(&mut self, action: &str) -> Result<Outcome> {
        match action {
            "group.create" => self.group_create()?,
            "group.field.next"
            | "group.field.previous"
            | "group.pick.up"
            | "group.pick.down"
            | "group.pick.toggle" => self.group_field_action(action)?,
            "group.rename" | "group.members" | "group.task" | "group.roles"
            | "group.mention" | "group.route" | "group.retry"
            | "group.tasks" | "group.member_group" => {
                self.group_form(action)?
            }
            "group.refresh" => self.group_form_refresh()?,
            "group.input" => self.group_focus_input(self.group_context()?)?,
            "group.pause" => {
                let group = self.group(self.group_context()?)?;
                return Ok(Outcome::Done(Some(Box::new(
                    Command::Collaborate(Action::Pause {
                        group: group.id,
                        revision: group.revision,
                        paused: !group.paused,
                    }),
                ))));
            }
            "group.open" => {
                let Some(Page::List(name)) = self.group_page() else {
                    return Err(failure("请选择群列表"));
                };
                let ids = self.group_list_ids(name.as_deref());
                let selected = self
                    .desktop
                    .focused()
                    .and_then(|w| self.desktop.window(w))
                    .map_or(0, |w| w.viewport.selection);
                let id = ids
                    .get(selected)
                    .copied()
                    .ok_or_else(|| failure("群列表为空"))?;
                self.group_open(id)?;
            }
            "group.up" | "group.down" => {
                let count = match self.group_page() {
                    Some(Page::List(name)) => {
                        self.group_list_ids(name.as_deref()).len()
                    }
                    Some(Page::Messages(group)) => self
                        .snapshot
                        .collaboration
                        .messages
                        .iter()
                        .filter(|m| m.group == *group)
                        .count(),
                    _ => 0,
                };
                let window = self
                    .desktop
                    .focused()
                    .ok_or_else(|| failure("群窗口已关闭"))?;
                let viewport =
                    self.desktop.viewport_mut(window).map_err(failure)?;
                viewport.selection = if action == "group.up" {
                    viewport.selection.saturating_sub(1)
                } else {
                    (viewport.selection + 1).min(count.saturating_sub(1))
                };
            }
            "group.reply" => {
                let group = self.group_context()?;
                let message = self.group_selected(group)?;
                self.group_focus_input(group)?;
                let buffer = self
                    .desktop
                    .window(self.desktop.focused().unwrap())
                    .unwrap()
                    .buffer;
                self.groups.reply_to.insert(buffer, message);
                self.message = format!("回复消息 #{message} · Enter发送");
            }
            "group.submit" => return Err(failure("群提交需要受管输入服务")),
            _ => return Err(failure("未知群动作")),
        }
        self.refresh_groups();
        Ok(Outcome::Done(None))
    }
    pub(crate) fn group_edit_tokens(
        &mut self,
        buffer: BufferId,
        before: &str,
        after: &str,
        range: std::ops::Range<usize>,
        replacement: &str,
    ) {
        let Some(draft) = self.groups.mentions.get_mut(&buffer) else {
            return;
        };
        if let Err(error) = crate::group_mentions::update_tokens(
            before,
            after,
            draft,
            range,
            replacement,
        ) {
            self.message = format!("{error} · 请重新选择提及");
        }
    }
}
