//! 字段布局、真实光标及表单切换的属性回归。
use super::*;
use proptest::prelude::*;
use ratatui::{Terminal, backend::TestBackend};

proptest! {
    #![proptest_config(ProptestConfig::with_cases(16))]
    #[test]
    fn padding_keeps_content_inside_surface(
        width in 1u16..180, height in 1u16..70,
        x in 0u16..20, y in 0u16..20,
    ) {
        let outer = Rect::new(x, y, width, height);
        let inner = padded(outer);
        prop_assert_eq!(inner.intersection(outer), inner);
        prop_assert!(inner.width > 0 && inner.height > 0);
        if width >= 5 { prop_assert_eq!(inner.x, x + 2); }
        if height >= 3 { prop_assert_eq!(inner.y, y + 1); }
    }

    #[test]
    fn inline_grapheme_caret_and_field_drafts(
        count in 1usize..14, width in 20u16..110,
        height in 8u16..40,
    ) {
        let mut ui = crate::groups::tests::ui(1);
        ui.last_area = Rect::new(0, 0, width, height);
        ui.group_create().unwrap();
        let id = ui.desktop.focused().unwrap();
        ui.insert_text(&"中👨‍👩‍👧e\u{301}".repeat(count));
        // 直接走共享编辑器，光标移位与字素删除沿原编辑语义。
        ui.pane().editor.left();
        ui.pane().editor.backspace();
        let cursor = ui.pane_ref().unwrap().editor.cursor;
        ui.desktop.viewport_mut(id).unwrap().cursor = cursor;
        let expected = ui.pane_ref().unwrap().editor.text.clone();
        ui.group_field_action("group.field.next").unwrap();
        ui.group_field_action("group.field.previous").unwrap();
        prop_assert_eq!(&ui.pane_ref().unwrap().editor.text, &expected);
        prop_assert_eq!(ui.desktop.window(id).unwrap().viewport.cursor, cursor);
        let area = ui.desktop.arrange(ui.last_area).into_iter()
            .find(|p| p.window == id).unwrap().area;
        let mut terminal = Terminal::new(TestBackend::new(width, height))
            .unwrap();
        terminal.draw(|frame| {
            assert!(ui.render_group_form(frame, id, area));
        }).unwrap();
        let position = terminal.get_cursor_position().unwrap();
        let inner = padded(area);
        prop_assert!(position.x >= inner.x && position.x < inner.right());
        prop_assert!(position.y >= inner.y && position.y < inner.bottom());
        // 实际屏幕光标与同一布局返回的字素位置逐格对应。
        let Some(Page::Form(form)) = ui.group_page() else { panic!() };
        let chrome = u16::from(inner.height >= 4);
        let body_height = inner.height - 2 * chrome;
        let rows = form.field_rows(inner.width as usize,
            &ui.pane_ref().unwrap().editor);
        let (col, row) = rows.caret.unwrap();
        let scroll = rows.focus.saturating_sub(body_height as usize - 1);
        prop_assert_eq!(position.x, inner.x + col as u16);
        prop_assert_eq!(position.y,
            inner.y + chrome + (row - scroll) as u16);
    }

    #[test]
    fn click_and_vertical_navigation_share_wrapped_field_geometry(
        count in 8usize..40, width in 20u16..90, height in 8u16..24,
    ) {
        let mut ui = crate::groups::tests::ui(1);
        ui.last_area = Rect::new(0, 0, width, height);
        ui.group_create().unwrap();
        let id = ui.desktop.focused().unwrap();
        let prefix = "中文".repeat(count);
        ui.insert_text(&format!("{prefix}\n验收"));
        let area = ui.desktop.arrange(ui.last_area).into_iter()
            .find(|p| p.window == id).unwrap().area;
        let geometry = ui.group_geometry(id, area).unwrap();
        let target = geometry.rows.targets.iter().enumerate()
            .filter(|(_, (field, choice, _))| *field == 0 && choice.is_none())
            .map(|(index, _)| index).next_back().unwrap();
        let x = geometry.body.x + geometry.label_width as u16;
        let y = geometry.body.y + (target - geometry.scroll) as u16;
        // 走实际工作区点击入口，选中文字最后一行的起点。
        ui.click(x, y).unwrap();
        prop_assert_eq!(ui.pane_ref().unwrap().editor.cursor, prefix.len() + 1);
        let text_width = geometry.body.width as usize - geometry.label_width;
        let (_, row) = ui.pane_ref().unwrap().editor.position(text_width);
        ui.group_field_action("group.pick.up").unwrap();
        let (column, moved) = ui.pane_ref().unwrap().editor.position(text_width);
        prop_assert_eq!(column, 0);
        prop_assert_eq!(moved, row - 1);
        ui.group_field_action("group.pick.down").unwrap();
        prop_assert_eq!(ui.pane_ref().unwrap().editor.cursor, prefix.len() + 1);
        let viewport = ui.group_form_viewport(id, area).unwrap();
        prop_assert_eq!(viewport.scroll as usize,
            ui.group_geometry(id, area).unwrap().scroll);
    }

    #[test]
    fn choices_and_invalid_number_keep_focus_and_draft(count in 9usize..60) {
        let mut ui = crate::groups::tests::ui(1);
        ui.group_create().unwrap();
        let id = ui.desktop.focused().unwrap();
        let buffer = ui.desktop.window(id).unwrap().buffer;
        ui.insert_text("中文群");
        let Some(Page::Form(form)) = ui.groups.pages.get_mut(&buffer)
            else { panic!() };
        for field in &mut form.fields[1..3] {
            field.choices = (0..count).map(|n|
                (n as Id, format!("成员{n}"))).collect();
        }
        ui.group_field_action("group.field.next").unwrap();
        for _ in 1..count {
            ui.group_field_action("group.pick.down").unwrap();
        }
        ui.group_field_action("group.pick.toggle").unwrap();
        ui.group_field_action("group.field.next").unwrap();
        ui.group_field_action("group.pick.toggle").unwrap();
        ui.group_field_action("group.pick.down").unwrap();
        ui.group_field_action("group.pick.toggle").unwrap();
        ui.group_field_action("group.field.next").unwrap();
        ui.insert_text("invalid");
        prop_assert!(ui.group_form_command().is_err());
        prop_assert_eq!(ui.desktop.focused(), Some(id));
        prop_assert!(ui.pane_ref().unwrap().editor.text.contains("invalid"));
        let Some(Page::Form(form)) = ui.group_page() else { panic!() };
        prop_assert_eq!(&form.fields[1].selected, &vec![(count - 1) as Id]);
        prop_assert_eq!(&form.fields[2].selected, &vec![0, 1]);
    }
}
