//! 群表单的编辑、提及插入与显式修订刷新。
use super::*;
use magumu_session_api::Command;
impl Ui {
    pub(crate) fn group_form_sync(&mut self) {
        if !matches!(self.group_page(), Some(Page::Form(_))) {
            return;
        }
        let Some(window) =
            self.desktop.focused().and_then(|w| self.desktop.window(w))
        else {
            return;
        };
        let buffer = window.buffer;
        let editor = self
            .desktop
            .buffer(buffer)
            .and_then(|b| b.content.pane.as_ref())
            .map(|p| p.editor.clone());
        if let (Some(Page::Form(form)), Some(editor)) =
            (self.groups.pages.get_mut(&buffer), editor)
        {
            form.fields[form.active].editor = editor;
        }
        let summary = self.groups.pages.iter().find_map(|(id, page)| {
            matches!(page, Page::Summary(target) if *target == buffer)
                .then_some(*id)
        });
        if let Some(summary) = summary {
            self.refresh_group_buffer(summary);
        }
    }
    pub(crate) fn group_field_action(&mut self, action: &str) -> Result<()> {
        self.group_form_sync();
        let window = self
            .desktop
            .focused()
            .ok_or_else(|| failure("表单已关闭"))?;
        let buffer = self.desktop.window(window).unwrap().buffer;
        let Some(Page::Form(form)) = self.groups.pages.get_mut(&buffer) else {
            return Err(failure("请先打开群表单"));
        };
        match action {
            "group.field.next" => {
                form.active = (form.active + 1) % form.fields.len()
            }
            "group.field.previous" => {
                form.active =
                    (form.active + form.fields.len() - 1) % form.fields.len()
            }
            "group.pick.up" | "group.pick.down" => {
                let field = &mut form.fields[form.active];
                field.cursor = if action.ends_with("up") {
                    field.cursor.saturating_sub(1)
                } else {
                    (field.cursor + 1)
                        .min(field.choices.len().saturating_sub(1))
                };
            }
            "group.pick.toggle" => {
                let field = &mut form.fields[form.active];
                if let Some((id, _)) = field.choices.get(field.cursor) {
                    let id = *id;
                    if field.selected.contains(&id) {
                        field.selected.retain(|v| *v != id);
                    } else {
                        if !field.multiple {
                            field.selected.clear();
                        }
                        field.selected.push(id);
                    }
                } else {
                    field.editor.insert(" ");
                }
            }
            _ => {}
        }
        let editor = form.fields[form.active].editor.clone();
        let cursor = editor.cursor;
        let _ = self.desktop.update_buffer(buffer, |b| {
            b.pane.as_mut().unwrap().editor = editor
        });
        self.desktop.viewport_mut(window).map_err(failure)?.cursor = cursor;
        self.group_form_sync();
        Ok(())
    }
    pub(crate) fn group_form_refresh(&mut self) -> Result<()> {
        self.group_form_sync();
        let Some(Page::Form(form)) = self.group_page().cloned() else {
            return Err(failure("请先打开群表单"));
        };
        let group = match form.kind {
            Kind::Create => return Ok(()),
            Kind::Rename(id)
            | Kind::Members(id)
            | Kind::Roles(id)
            | Kind::Task(id, _)
            | Kind::Mention(id, ..)
            | Kind::Route(id, _)
            | Kind::Retry(id, _)
            | Kind::Control(id)
            | Kind::MemberGroup(id) => id,
        };
        let revision = self.group(group)?.revision;
        let routing_revision = match form.kind {
            Kind::Route(group, message) => {
                self.group_routing_revision(group, message)
            }
            _ => form.routing_revision,
        };
        let buffer = self
            .desktop
            .window(form.window)
            .ok_or_else(|| failure("表单已关闭"))?
            .buffer;
        if let Some(Page::Form(form)) = self.groups.pages.get_mut(&buffer) {
            form.revision = revision;
            form.routing_revision = routing_revision;
        }
        self.desktop
            .update_buffer(buffer, |_| {})
            .map_err(failure)?;
        self.group_form_sync();
        self.message =
            format!("已采用群最新修订 r{revision}，字段保留；Enter再次提交");
        Ok(())
    }
    pub(crate) fn group_form_command(&mut self) -> Result<Option<Command>> {
        self.group_form_sync();
        let Some(Page::Form(form)) = self.group_page().cloned() else {
            return Ok(None);
        };
        if let Kind::Mention(_, window, buffer, revision) = form.kind {
            let id = form.fields[0].id()?;
            let mention = form.mention(id)?;
            let label = form
                .mentions
                .get(id as usize)
                .ok_or_else(|| failure("提及已失效"))?
                .1
                .clone();
            if self
                .desktop
                .window(window)
                .is_none_or(|w| w.buffer != buffer)
                || self
                    .desktop
                    .buffer(buffer)
                    .is_none_or(|b| b.revision != revision)
            {
                return Err(failure("提及目标已改变，草稿保留"));
            }
            let cursor = self.desktop.window(window).unwrap().viewport.cursor;
            let pane = self
                .desktop
                .buffer_mut(buffer)
                .unwrap()
                .content
                .pane
                .as_mut()
                .unwrap();
            let draft = self
                .groups
                .mentions
                .get_mut(&buffer)
                .ok_or_else(|| failure("群草稿已关闭"))?;
            let range = crate::group_mentions::insert(
                &mut pane.editor.text,
                draft,
                cursor..cursor,
                mention,
                &label,
            )
            .map_err(failure)?;
            pane.editor.cursor = range.end;
            self.desktop
                .update_buffer(buffer, |_| {})
                .map_err(failure)?;
            self.desktop.viewport_mut(window).map_err(failure)?.cursor =
                range.end;
            self.group_close_form()?;
            return Ok(None);
        }
        form.command(self).map(Some)
    }
    pub(crate) fn group_close_form(&mut self) -> Result<()> {
        let Some(Page::Form(form)) = self.group_page().cloned() else {
            return Ok(());
        };
        let tab = self
            .desktop
            .active_tab()
            .ok_or_else(|| failure("表单已关闭"))?;
        let buffers: Vec<_> = self.groups.pages.iter().filter_map(|(id, page)|
            (matches!(page, Page::Form(f) if f.window == form.window)
                || matches!(page, Page::Summary(id2) if self.desktop.window(form.window)
                    .is_some_and(|w| w.buffer == *id2))).then_some(*id)).collect();
        self.desktop.close_tab(tab).map_err(failure)?;
        for buffer in buffers {
            self.desktop.release_buffer_views(buffer).map_err(failure)?;
        }
        if let Some((tab, window)) = form.return_focus
            && self.desktop.member(tab, window).is_some()
        {
            self.desktop.select_tab(tab).map_err(failure)?;
            self.focus_window(window)?;
        }
        Ok(())
    }
}
