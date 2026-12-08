//! 群窗口、专属草稿与原生表单；业务提交沿原Client确认。
mod actions;
mod construction;
mod fields;
mod forms;
use fields::{Field, Form, Kind};
#[cfg(test)]
mod runtime_tests;
mod submission;
#[cfg(test)]
mod task_view_tests;
#[cfg(test)]
mod tests;
mod views;
use crate::{Ui, framework::*, workspace::AppBuffer};
use magumu_session_api::{Error, Id, Result, collaboration::Group};
use std::collections::BTreeMap;
pub(crate) use submission::Submission;

#[derive(Clone)]
pub(crate) enum Page {
    List(Option<String>),
    Messages(Id),
    Composer(Id),
    Form(Form),
    Summary(BufferId),
}
#[derive(Default)]
pub(crate) struct Groups {
    pages: BTreeMap<BufferId, Page>,
    mentions: BTreeMap<BufferId, crate::group_mentions::MentionDraft>,
    reply_to: BTreeMap<BufferId, Id>,
}
fn failure(error: impl std::fmt::Display) -> Error {
    Error::InvalidTransition(error.to_string())
}
impl Ui {
    pub(crate) fn group(&self, id: Id) -> Result<&Group> {
        self.snapshot
            .collaboration
            .groups
            .iter()
            .find(|g| g.id == id)
            .ok_or_else(|| Error::Unknown(format!("群 {id}")))
    }
    pub(crate) fn group_page(&self) -> Option<&Page> {
        let window = self.desktop.window(self.desktop.focused()?)?;
        self.groups.pages.get(&window.buffer)
    }
    /// 按群身份查找已有输入窗口，导航继续保留该 Buffer 的草稿。
    pub(crate) fn group_composer_window(&self, group: Id) -> Option<WindowId> {
        self.desktop.windows().find_map(|window| {
            matches!(self.groups.pages.get(&window.buffer),
                Some(Page::Composer(id)) if *id == group)
            .then_some(window.id)
        })
    }
    pub(crate) fn group_list(&mut self, name: Option<&str>) -> Result<()> {
        let tab = self.desktop.create_tab("群列表");
        let buffer =
            self.desktop.create_buffer("群列表", AppBuffer::extension());
        self.groups
            .pages
            .insert(buffer, Page::List(name.map(str::to_owned)));
        let window =
            self.desktop.add_tiled(tab, buffer, true).map_err(failure)?;
        self.desktop.select_tab(tab).map_err(failure)?;
        self.focus_window(window)?;
        self.refresh_groups();
        Ok(())
    }
    pub(crate) fn group_named(&mut self, name: &str) -> Result<()> {
        let ids: Vec<_> = self
            .snapshot
            .collaboration
            .groups
            .iter()
            .filter(|group| group.name == name)
            .map(|group| group.id)
            .collect();
        match ids.as_slice() {
            [id] => self.group_open(*id),
            [] => Err(Error::Unknown(format!("群 {name}"))),
            _ => self.group_list(Some(name)),
        }
    }
    fn group_list_ids(&self, name: Option<&str>) -> Vec<Id> {
        self.snapshot
            .collaboration
            .groups
            .iter()
            .filter(|g| name.is_none_or(|name| g.name == name))
            .map(|g| g.id)
            .collect()
    }
    pub(crate) fn group_open(&mut self, id: Id) -> Result<()> {
        let title = format!("群 #{} · {}", id, self.group(id)?.name);
        let tab = self.desktop.create_tab(title.clone());
        let buffer = self.desktop.create_buffer(title, AppBuffer::extension());
        self.groups.pages.insert(buffer, Page::Messages(id));
        let window =
            self.desktop.add_tiled(tab, buffer, true).map_err(failure)?;
        let mut content = AppBuffer::extension();
        content.pane = Some(Default::default());
        let editor = self
            .desktop
            .create_buffer("群消息 · Enter发送 · Esc保留", content);
        self.groups.pages.insert(editor, Page::Composer(id));
        self.groups.mentions.insert(
            editor,
            crate::group_mentions::MentionDraft {
                group: id,
                tokens: vec![],
            },
        );
        self.desktop.select_tab(tab).map_err(failure)?;
        let input = self
            .desktop
            .split(window, Axis::Vertical, SplitSize::Second(7))
            .map_err(failure)?;
        self.bind_window(input, editor)?;
        self.focus_window(input)?;
        self.refresh_groups();
        Ok(())
    }
    pub(crate) fn refresh_groups(&mut self) {
        let pages: Vec<_> = self
            .groups
            .pages
            .iter()
            .map(|(id, page)| (*id, page.clone()))
            .collect();
        self.groups
            .pages
            .retain(|id, _| self.desktop.buffer(*id).is_some());
        self.groups
            .mentions
            .retain(|id, _| self.desktop.buffer(*id).is_some());
        for (buffer, _) in pages {
            self.refresh_group_buffer(buffer);
        }
    }
    fn refresh_group_buffer(&mut self, buffer: BufferId) {
        let Some(page) = self.groups.pages.get(&buffer) else {
            return;
        };
        let Some(lines) = self.group_lines(page) else {
            return;
        };
        if self
            .desktop
            .buffer(buffer)
            .is_some_and(|b| b.content.lines != lines)
        {
            let _ = self.desktop.update_buffer(buffer, |b| b.lines = lines);
        }
    }
    pub(crate) fn group_mode(&self) -> Option<&'static str> {
        match self.group_page()? {
            Page::Composer(_) => Some("group_edit"),
            Page::Form(_) => Some("group_form"),
            Page::List(_) | Page::Messages(_) => Some("group_browse"),
            Page::Summary(_) => None,
        }
    }
}
