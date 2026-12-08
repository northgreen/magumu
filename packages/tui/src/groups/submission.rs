//! 提交冻结值与成功后的精确清稿。
use super::*;
use magumu_session_api::{Command, ContentBlock, collaboration::Action};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum SendTarget {
    Group(Id),
}
#[derive(Clone)]
pub(crate) struct Submission {
    pub window: WindowId,
    pub buffer: BufferId,
    pub revision: u64,
    pub target: SendTarget,
    pub text: String,
    pub blocks: Vec<ContentBlock>,
    pub mentions: crate::group_mentions::MentionDraft,
    pub reply_to: Option<Id>,
}
impl Submission {
    pub(crate) fn capture(ui: &Ui) -> Result<Self> {
        let window = ui
            .desktop
            .focused()
            .ok_or_else(|| failure("请选择群输入窗口"))?;
        let view = ui
            .desktop
            .window(window)
            .ok_or_else(|| failure("窗口已关闭"))?;
        let buffer = ui
            .desktop
            .buffer(view.buffer)
            .ok_or_else(|| failure("草稿已关闭"))?;
        let Some(Page::Composer(group)) = ui.groups.pages.get(&buffer.id)
        else {
            return Err(failure("当前窗口为只读群视图"));
        };
        let pane = buffer
            .content
            .pane
            .as_ref()
            .ok_or_else(|| failure("群输入不可用"))?;
        let submission = Self {
            window,
            buffer: buffer.id,
            revision: buffer.revision,
            target: SendTarget::Group(*group),
            text: pane.editor.text.clone(),
            blocks: pane
                .attachments
                .iter()
                .cloned()
                .map(|image| ContentBlock::Image { image })
                .collect(),
            mentions: ui
                .groups
                .mentions
                .get(&buffer.id)
                .cloned()
                .ok_or_else(|| failure("群提及状态不可用"))?,
            reply_to: ui.groups.reply_to.get(&buffer.id).copied(),
        };
        submission.command(ui)?;
        Ok(submission)
    }
    pub(crate) fn command(&self, ui: &Ui) -> Result<Command> {
        let SendTarget::Group(group) = self.target;
        let current = ui.group(group)?;
        if current.paused {
            return Err(failure("群已暂停，草稿已保留"));
        }
        if self.text.trim().is_empty() && self.blocks.is_empty() {
            return Err(Error::InvalidArguments("请输入群消息".into()));
        }
        let mentions = crate::group_mentions::collect_mentions(
            &self.text,
            &self.mentions,
            current,
            &ui.snapshot,
        )
        .map_err(failure)?;
        magumu_session_api::attachments::validate_blocks(&self.blocks)?;
        Ok(Command::Collaborate(Action::Post {
            group,
            text: self.text.clone(),
            blocks: self.blocks.clone(),
            mentions,
            reply_to: self.reply_to,
        }))
    }
    pub(crate) fn accepted(&self, ui: &mut Ui) {
        if ui
            .desktop
            .window(self.window)
            .is_none_or(|w| w.buffer != self.buffer)
            || ui
                .desktop
                .buffer(self.buffer)
                .is_none_or(|b| b.revision != self.revision)
        {
            return;
        }
        let _ = ui.desktop.update_buffer(self.buffer, |content| {
            if let Some(pane) = &mut content.pane {
                pane.editor.take();
                pane.attachments.clear();
                pane.cancel_attachment_read();
            }
        });
        if let Some(draft) = ui.groups.mentions.get_mut(&self.buffer) {
            draft.tokens.clear();
        }
        ui.groups.reply_to.remove(&self.buffer);
    }
}
