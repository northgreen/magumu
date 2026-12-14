//! 编辑传播、鼠标和候选浮层生命周期；以UTF-8边界重定位共享内容的其他视图
use super::*;

impl Ui {
    pub(crate) fn replace_editor_text(
        &mut self,
        buffer: BufferId,
        text: String,
    ) -> Result<u64> {
        let window = self
            .desktop
            .focused()
            .filter(|id| {
                self.desktop
                    .window(*id)
                    .is_some_and(|window| window.buffer == buffer)
            })
            .or_else(|| {
                self.desktop
                    .windows()
                    .find(|window| window.buffer == buffer)
                    .map(|window| window.id)
            });
        let target = self
            .desktop
            .buffer_mut(buffer)
            .ok_or_else(|| framework_error(FrameworkError::UnknownBuffer))?;
        if !matches!(
            target.content.kind,
            BufferKind::Editor | BufferKind::Extension
        ) {
            return Err(Error::InvalidArguments(
                "当前视图不是可编辑区域，请先聚焦输入框".into(),
            ));
        }
        let pane = target.content.pane.get_or_insert_with(Default::default);
        let before = pane.editor.text.clone();
        if before != text {
            pane.editor.text = text;
            pane.editor.cursor = pane.editor.text.len();
        }
        if let Some(window) = window {
            self.edit_after(Some((window, buffer, before)));
        } else {
            self.desktop
                .update_buffer(buffer, |_| {})
                .map_err(framework_error)?;
        }
        Ok(self.desktop.buffer(buffer).unwrap().revision)
    }
    pub(crate) fn edit_before(&self) -> Option<(WindowId, BufferId, String)> {
        let id = self.desktop.focused()?;
        let w = self.desktop.window(id)?;
        let pane = self.desktop.buffer(w.buffer)?.content.pane.as_ref()?;
        Some((id, w.buffer, pane.editor.text.clone()))
    }
    pub(crate) fn edit_after(
        &mut self,
        before: Option<(WindowId, BufferId, String)>,
    ) {
        let Some((window, buffer, before)) = before else {
            return;
        };
        let Some(pane) = self
            .desktop
            .buffer(buffer)
            .and_then(|b| b.content.pane.as_ref())
        else {
            return;
        };
        let after = pane.editor.text.clone();
        let cursor = pane.editor.cursor;
        if before != after {
            if crate::vim::tracks(self, buffer) {
                crate::vim::record(self, window, buffer, before.clone());
            }
            let mut prefix = before
                .bytes()
                .zip(after.bytes())
                .take_while(|(a, b)| a == b)
                .count();
            while !before.is_char_boundary(prefix)
                || !after.is_char_boundary(prefix)
            {
                prefix -= 1;
            }
            let mut suffix = before[prefix..]
                .bytes()
                .rev()
                .zip(after[prefix..].bytes().rev())
                .take_while(|(a, b)| a == b)
                .count();
            while !before.is_char_boundary(before.len() - suffix)
                || !after.is_char_boundary(after.len() - suffix)
            {
                suffix -= 1;
            }
            let old_end = before.len() - suffix;
            let new_end = after.len() - suffix;
            self.group_edit_tokens(
                buffer,
                &before,
                &after,
                prefix..old_end,
                &after[prefix..new_end],
            );
            let rebase = |position: usize| {
                let result = if position >= old_end {
                    new_end + position.saturating_sub(old_end)
                } else if position > prefix {
                    new_end
                } else {
                    position
                };
                result.min(after.len())
            };
            let ids = self
                .desktop
                .windows()
                .filter(|w| w.buffer == buffer)
                .map(|w| w.id)
                .collect::<Vec<_>>();
            let focused = self.desktop.focused();
            for id in ids {
                let view = self.desktop.viewport_mut(id).unwrap();
                if Some(id) == focused {
                    view.follow = true;
                }
                view.cursor = if id == window && focused == Some(window) {
                    cursor
                } else {
                    rebase(view.cursor)
                };
            }
            for ((_, id), view) in &mut self.saved_views {
                if *id == buffer {
                    view.cursor = rebase(view.cursor);
                }
            }
            self.desktop.rebase_saved_cursors(buffer, rebase);
            let _ = self.desktop.update_buffer(buffer, |_| {});
        }
        self.save_cursor();
        self.group_form_sync();
        if crate::vim::tracks(self, buffer) {
            crate::vim::updated(self, window, buffer);
        }
    }
    /// 仅在焦点可编辑时插入原文，随后同步其他视图字节光标；只读窗口无操作
    pub fn insert_text(&mut self, text: &str) {
        if crate::vim::enabled(self) {
            crate::vim::paste(self, text);
            return;
        }
        if self
            .desktop
            .focused()
            .and_then(|id| self.desktop.window(id))
            .and_then(|window| self.desktop.buffer(window.buffer))
            .is_none_or(|buffer| buffer.content.pane.is_none())
        {
            return;
        }
        let before = self.edit_before();
        self.pane().editor.insert(text);
        self.edit_after(before);
    }
    /// 按最近布局处理终端列x/行y点击；候选只填词，工具只选原历史身份
    pub fn click(&mut self, x: u16, y: u16) -> Result<()> {
        let Some(id) = self.desktop.hit_test(self.last_area, x, y) else {
            return Ok(());
        };
        let window = self.desktop.window(id).unwrap().clone();
        let kind = self.desktop.buffer(window.buffer).unwrap().content.kind;
        if let Some(area) = self
            .desktop
            .arrange(self.last_area)
            .into_iter()
            .find(|place| place.window == id)
            .map(|place| place.area)
            && crate::render::buffer_tabs::visible(&window)
        {
            let row = crate::render::buffer_tabs::row(&window, area);
            if row.contains((x, y).into()) {
                let tabs = crate::render::buffer_tabs::layout(
                    &self.desktop,
                    &window,
                    area,
                );
                if let Some(tab) =
                    tabs.iter().find(|tab| tab.area.contains((x, y).into()))
                {
                    self.select_buffer_tab(id, tab.index)?;
                } else if window.focusable {
                    self.focus_window(id)?;
                }
                return Ok(());
            }
        }
        if self.group_form_click(id, x, y)? {
            return Ok(());
        }
        if kind == BufferKind::Agents {
            // 目录的标题与空白也接受焦点，真实条目才更新选择。
            if window.focusable && self.desktop.active_member(id).is_some() {
                self.focus_window(id)?;
            }
            if let Some(index) = self.agent_row_at(id, x, y) {
                self.sidebar_select(index)?;
            }
            return Ok(());
        }
        if kind == BufferKind::Extension
            && self
                .desktop
                .buffer(window.buffer)
                .is_some_and(|b| b.content.inspection.is_some())
        {
            self.focus_window(id)?;
            if let Some(index) = self.agent_row_at(id, x, y) {
                self.desktop
                    .viewport_mut(id)
                    .map_err(framework_error)?
                    .selection = index;
            }
            return Ok(());
        }
        if kind == BufferKind::Candidates {
            let placement = self
                .desktop
                .arrange(self.last_area)
                .into_iter()
                .find(|p| p.window == id)
                .unwrap();
            let Some(TabWindow {
                mode: WindowMode::Floating(float),
                ..
            }) = self.desktop.active_member(id)
            else {
                return Ok(());
            };
            let Anchor::Window(parent) = float.anchor else {
                return Ok(());
            };
            let inner = window.content_rect(placement.area);
            if !inner.contains((x, y).into())
                || y >= inner.bottom().saturating_sub(1)
            {
                return Ok(());
            }
            self.focus_window(parent)?;
            if crate::vim::enabled(self) {
                self.pane().undo.split();
            }
            let before = self.edit_before();
            let pane = self.pane();
            let count = pane.completion.candidates(&pane.editor).len();
            let rows = inner.height.saturating_sub(1).max(1) as usize;
            let offset = pane.completion.selected.saturating_sub(rows - 1);
            let index = offset + (y - inner.y) as usize;
            if index < count {
                pane.completion.selected = index;
                pane.completion.accept(&mut pane.editor);
            }
            if crate::vim::enabled(self) {
                crate::vim::completion::applied(self, &before);
            }
            self.edit_after(before);
            if crate::vim::enabled(self) {
                self.pane().undo.split();
            }
            return Ok(());
        }
        if window.focusable {
            self.focus_window(id)?;
            if super::scene::scroll(self, id, Some((x, y)), 0) {
                return Ok(());
            }
            if kind == BufferKind::Tasks
                && let Some(task) = crate::render::task_at(self, id, x, y)
                && let Some(index) =
                    self.snapshot.tasks.keys().position(|key| *key == task)
            {
                self.desktop.viewport_mut(id).unwrap().selection = index;
                self.selected_task = index;
            }
            if kind == BufferKind::Conversation {
                if let Some(tool) = crate::render::tool_at(self, id, x, y) {
                    self.notify(
                        crate::notifications::Level::Info,
                        format!(
                            "已选择工具 {} · Run #{} · F5 查看完整记录",
                            tool.call, tool.run
                        ),
                    );
                    self.selected_tools.insert(id, tool);
                } else {
                    self.selected_tools.remove(&id);
                }
            }
        }
        Ok(())
    }
    /// 将目录内容坐标映射为条目索引，复用正文准备的屏幕行映射。
    fn agent_row_at(&self, id: WindowId, x: u16, y: u16) -> Option<usize> {
        let window = self.desktop.window(id)?;
        let buffer = self.desktop.buffer(window.buffer)?;
        let placement = self
            .desktop
            .arrange(self.last_area)
            .into_iter()
            .find(|p| p.window == id)?;
        let inner = window.content_rect(placement.area);
        if !inner.contains((x, y).into()) {
            return None;
        }
        let layouts = self.wrap_cache.borrow();
        let layout = layouts.get(&(
            window.buffer,
            inner.width.max(1),
            window.viewport.selection,
        ))?;
        if !layout.current(buffer.revision) {
            return None;
        }
        let screen =
            usize::from(window.viewport.scroll) + usize::from(y - inner.y);
        if screen >= layout.count() {
            return None;
        }
        let prefix = if buffer.content.kind == BufferKind::Agents {
            buffer.content.lines.len()
        } else {
            0
        };
        let mut row = layout.logical_line(screen).checked_sub(prefix)?;
        for (index, item) in buffer.content.items.iter().enumerate() {
            let height = item.line_count();
            if row < height {
                if item
                    .styled_lines
                    .as_ref()
                    .is_some_and(|lines| lines[row].spans.is_empty())
                {
                    return None;
                }
                return Some(index);
            }
            row -= height;
        }
        None
    }
    /// 滚动命中窗口最内层Scroll或列表选择；delta为有符号行/条目增量
    pub fn scroll_at(&mut self, x: u16, y: u16, delta: i32) {
        if let Some(id) = self.desktop.hit_test(self.last_area, x, y) {
            // 连续输入以当前画面为基准；撤掉翻页的待到达目标，不跳到旧目标。
            self.scroll_motions.retain(|key, _| key.0 != id);
            if self.which_key.window == Some(id) {
                self.which_key.scroll =
                    self.which_key.scroll.saturating_add_signed(delta as isize);
                self.sync_which_key();
                return;
            }
            if self
                .desktop
                .window(id)
                .and_then(|w| self.desktop.buffer(w.buffer))
                .is_some_and(|b| b.content.scene.is_some())
            {
                super::scene::scroll(self, id, Some((x, y)), delta);
                return;
            }
            let window = self.desktop.window(id).unwrap();
            let buffer = &self.desktop.buffer(window.buffer).unwrap().content;
            if buffer.kind == BufferKind::Agents {
                if let Err(error) = self.sidebar_move(delta as isize) {
                    self.notify(
                        crate::notifications::Level::Error,
                        error.to_string(),
                    );
                }
                return;
            }
            let count = match buffer.kind {
                BufferKind::Agents
                | BufferKind::Tasks
                | BufferKind::Palette
                | BufferKind::Buffers => Some(buffer.items.len()),
                BufferKind::Inbox => Some(buffer.pages.len()),
                BufferKind::Extension if !buffer.items.is_empty() => {
                    Some(buffer.items.len())
                }
                _ => None,
            };
            if let Some(count) = count {
                let selection = (buffer.kind == BufferKind::Tasks).then(|| {
                    crate::task_graph::navigate(
                        &buffer.items,
                        window.viewport.selection,
                        delta as isize,
                    )
                });
                let view = self.desktop.viewport_mut(id).unwrap();
                view.selection = selection.unwrap_or_else(|| {
                    (view.selection as i64 + i64::from(delta))
                        .clamp(0, count.saturating_sub(1) as i64)
                        as usize
                });
            } else if !crate::components::history_pages::scroll(self, id, delta)
            {
                // resize间隙沿用最后成功的同Buffer/页边界，不放大到u16上限。
                let window = self.desktop.window(id).unwrap();
                let limit = self
                    .scroll_bounds
                    .get(&id)
                    .filter(|(buffer, _, page, _)| {
                        *buffer == window.buffer
                            && *page == window.viewport.selection
                    })
                    .map_or(0, |(_, _, _, limit)| *limit);
                self.scroll_window_by(id, delta, limit);
            }
            if self.desktop.focused() == Some(id) {
                self.sync_focus();
            }
        }
    }
    /// 列表选项变化需要重新投影；正文和Surface只改变已有几何的视口。
    pub(crate) fn wheel_viewport_only(&self, x: u16, y: u16) -> bool {
        self.desktop
            .hit_test(self.last_area, x, y)
            .and_then(|id| self.desktop.window(id))
            .and_then(|window| self.desktop.buffer(window.buffer))
            .is_none_or(|buffer| {
                buffer.content.scene.is_some()
                    || !matches!(
                        buffer.content.kind,
                        BufferKind::Agents
                            | BufferKind::Tasks
                            | BufferKind::Palette
                            | BufferKind::Buffers
                            | BufferKind::Inbox
                    )
            })
    }
    pub(crate) fn sync_candidates(&mut self) {
        crate::components::argument_completion::invalidate(self);
        crate::commands::entities::refresh(self);
        let editor = self
            .desktop
            .focused()
            .filter(|_| self.focused_kind() == Some(BufferKind::Editor));
        let visible = editor.is_some() && {
            let pane = self.pane();
            !pane.completion.candidates(&pane.editor).is_empty()
        };
        if !visible {
            if let Some(id) = self.candidate_window.take() {
                let _ = self.desktop.close_window(id);
            }
            return;
        }
        let editor = editor.unwrap();
        let tab = self.desktop.active_tab().unwrap();
        let Some(buffers) = self.current_agent_buffers() else {
            return;
        };
        let buffer = buffers.candidates;
        let count = {
            let pane = self.pane();
            pane.completion.candidates(&pane.editor).len()
        };
        let requested = (count as u16 + 3).min(9);
        let input_area = self
            .desktop
            .arrange(self.last_area)
            .into_iter()
            .find(|p| p.window == editor)
            .map(|p| p.area)
            .unwrap_or_default();
        let above = input_area.y.saturating_sub(self.last_area.y);
        let below = self.last_area.bottom().saturating_sub(input_area.bottom());
        let (align, height) = if above >= 4 {
            (Align::AboveLeft, requested.min(above))
        } else if below >= 4 {
            (Align::BelowLeft, requested.min(below))
        } else {
            (Align::BelowLeft, requested)
        };
        let placement = FloatPlacement {
            anchor: Anchor::Window(editor),
            align,
            width: Dimension::Percent(100),
            height: Dimension::Cells(height),
            layer: 200,
            ..Default::default()
        };
        if let Some(id) = self.candidate_window {
            if self.desktop.member(tab, id).is_some() {
                let _ = self.desktop.bind(id, buffer);
                let _ = self.desktop.set_float(id, placement);
                return;
            }
            let _ = self.desktop.close_window(id);
        }
        self.candidate_window =
            self.desktop.open_float(tab, buffer, placement, false).ok();
        if let Some(id) = self.candidate_window {
            let options = crate::framework::WindowOptions {
                tab_bar: false,
                ..Default::default()
            };
            let _ = self.desktop.set_window_options(id, options);
        }
    }
}
