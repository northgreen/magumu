//! 群表单复用框架模态、锚定与焦点恢复，保留当前页的原布局。
use crate::groups::*;

impl Ui {
    pub(in crate::groups) fn open_group_overlay(
        &mut self,
        tab: TabId,
        buffer: BufferId,
    ) -> Result<WindowId> {
        let window = self
            .desktop
            .open_float(
                tab,
                buffer,
                FloatPlacement {
                    modal: true,
                    ..Default::default()
                },
                true,
            )
            .map_err(failure)?;
        self.desktop
            .set_window_options(
                window,
                WindowOptions {
                    border: false,
                    backdrop: Backdrop::Dim,
                    ..Default::default()
                },
            )
            .map_err(failure)?;
        Ok(window)
    }

    pub(in crate::groups) fn open_group_field(
        &mut self,
        tab: TabId,
        parent: WindowId,
        buffer: BufferId,
    ) -> Result<WindowId> {
        let window = self
            .desktop
            .open_float(
                tab,
                buffer,
                FloatPlacement {
                    anchor: Anchor::Window(parent),
                    align: Align::BottomRight,
                    width: Dimension::Percent(100),
                    height: Dimension::Percent(30),
                    modal: true,
                    ..Default::default()
                },
                true,
            )
            .map_err(failure)?;
        self.desktop
            .set_window_options(
                window,
                WindowOptions {
                    border: false,
                    ..Default::default()
                },
            )
            .map_err(failure)?;
        Ok(window)
    }

    pub(in crate::groups) fn close_group_overlay(
        &mut self,
        input: WindowId,
    ) -> Result<()> {
        let buffer = self
            .desktop
            .window(input)
            .ok_or_else(|| failure("表单已关闭"))?
            .buffer;
        let summary = self.groups.pages.iter().find_map(|(id, page)| {
            matches!(page, Page::Summary(target) if *target == buffer)
                .then_some(*id)
        });
        let parent = self
            .desktop
            .windows()
            .find(|window| Some(window.buffer) == summary)
            .map(|window| window.id)
            .unwrap_or(input);
        self.desktop.close_window(input).map_err(failure)?;
        if parent != input {
            self.desktop.close_window(parent).map_err(failure)?;
        }
        Ok(())
    }

    /// 群表单与字段输入使用已有主题语义色，供通用绘制层选择底色。
    pub(crate) fn group_form_surface(
        &self,
        window: WindowId,
    ) -> Option<&'static str> {
        let window = self.desktop.window(window)?;
        match self.groups.pages.get(&window.buffer)? {
            Page::Summary(_) => Some("command.surface"),
            Page::Form(_) => Some("command.input"),
            _ => None,
        }
    }

    pub(in crate::groups) fn group_form_rows(&self, input: WindowId) -> usize {
        let placements = self.desktop.arrange(self.last_area);
        let Some(field) = placements.iter().find(|p| p.window == input) else {
            return 1;
        };
        let Some(tab) = self.desktop.active_tab() else {
            return 1;
        };
        let Some(TabWindow {
            mode: WindowMode::Floating(placement),
            ..
        }) = self.desktop.member(tab, input)
        else {
            return 1;
        };
        let Anchor::Window(parent) = placement.anchor else {
            return 1;
        };
        placements
            .iter()
            .find(|p| p.window == parent)
            .map_or(1, |body| {
                field.area.y.saturating_sub(body.area.y + 1) as usize
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use ratatui::layout::Rect;

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(12))]
        #[test]
        fn overlay_keeps_page_focus_and_draft(
            group in 1u64..1_000_000,
            draft in "[a-z]{1,32}",
            width in 48u16..200,
            height in 12u16..70,
        ) {
            let mut ui = crate::groups::tests::ui(group);
            ui.last_area = Rect::new(0, 0, width, height);
            ui.group_open(group).unwrap();
            ui.insert_text(&draft);
            let tab = ui.desktop.active_tab().unwrap();
            let window = ui.desktop.focused().unwrap();
            let buffer = ui.desktop.window(window).unwrap().buffer;
            let layout = ui.desktop.tab(tab).unwrap().layout.clone();
            ui.group_form("group.rename").unwrap();
            prop_assert_eq!(ui.desktop.active_tab(), Some(tab));
            prop_assert_eq!(&ui.desktop.tab(tab).unwrap().layout, &layout);
            prop_assert!(ui.desktop.modal().is_some());
            let input = ui.desktop.focused().unwrap();
            prop_assert_eq!(ui.group_form_surface(input),
                Some("command.input"));
            let overlays: Vec<_> = ui.desktop.arrange(ui.last_area)
                .into_iter().filter(|p| p.floating).collect();
            prop_assert_eq!(overlays.len(), 2);
            for overlay in overlays {
                prop_assert_eq!(overlay.area.intersection(ui.last_area),
                    overlay.area);
                prop_assert!(overlay.area.width < width);
            }
            ui.insert_text("editing");
            ui.group_close_form().unwrap();
            prop_assert_eq!(ui.desktop.active_tab(), Some(tab));
            prop_assert_eq!(ui.desktop.focused(), Some(window));
            prop_assert!(ui.desktop.modal().is_none());
            prop_assert!(ui.desktop.window(input).is_none());
            prop_assert_eq!(&ui.desktop.buffer(buffer).unwrap().content
                .pane.as_ref().unwrap().editor.text, &draft);
        }

        #[test]
        fn choice_view_follows_cursor_and_tab_preserves_field(
            group in 1u64..1_000_000,
            count in 30usize..80,
            width in 48u16..120,
            height in 12u16..40,
        ) {
            let mut ui = crate::groups::tests::ui(group);
            ui.last_area = Rect::new(0, 0, width, height);
            ui.group_create().unwrap();
            ui.insert_text("draft");
            ui.group_field_action("group.field.next").unwrap();
            let buffer = ui.desktop.window(ui.desktop.focused().unwrap())
                .unwrap().buffer;
            let Some(Page::Form(form)) = ui.groups.pages.get_mut(&buffer)
                else { panic!("群表单"); };
            form.fields[1].choices = (0..count)
                .map(|i| (i as Id, format!("member{i}"))).collect();
            for _ in 1..count {
                ui.group_field_action("group.pick.down").unwrap();
            }
            let Some(Page::Form(form)) = ui.groups.pages.get(&buffer)
                else { panic!("群表单"); };
            let rows = form.lines(&ui);
            let last = format!("› [ ] member{} #{}", count - 1, count - 1);
            prop_assert!(rows.iter().any(|row| row.contains(&last)));
            prop_assert!(rows.len() < count);
            ui.group_field_action("group.pick.toggle").unwrap();
            ui.group_field_action("group.field.previous").unwrap();
            prop_assert!(ui.pane_ref().unwrap().editor.text.contains("draft"));
            ui.group_close_form().unwrap();
        }
    }
}
