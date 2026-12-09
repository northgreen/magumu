//! 群表单使用单个居中模态浮窗，关闭后恢复原页面。
use crate::groups::*;

impl Ui {
    pub(in crate::groups) fn open_group_overlay(
        &mut self,
        tab: TabId,
        buffer: BufferId,
        rows: u16,
    ) -> Result<WindowId> {
        let window = self
            .desktop
            .open_float(
                tab,
                buffer,
                FloatPlacement {
                    width: Dimension::Cells(76),
                    height: Dimension::Cells(rows),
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
                    title: false,
                    backdrop: Backdrop::Dim,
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
        self.desktop.close_window(input).map_err(failure)
    }
}

#[cfg(test)]
mod tests {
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
            let overlays: Vec<_> = ui.desktop.arrange(ui.last_area)
                .into_iter().filter(|p| p.floating).collect();
            prop_assert_eq!(overlays.len(), 1);
            for overlay in overlays {
                prop_assert_eq!(overlay.area.intersection(ui.last_area),
                    overlay.area);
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
    }
}
