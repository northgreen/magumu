//! 图详情阅读锚点与已展示画面的连续输入命中回归。
use super::*;
use magumu_orchestration::{Snapshot, Task};
use proptest::prelude::*;

fn fixture(base: u64) -> (Ui, WindowId, Rect) {
    let mut snapshot = Snapshot::default();
    for offset in 0..2 {
        let id = base + offset;
        let result = (0..120)
            .map(|row| format!("detail-{id}-{row}"))
            .collect::<Vec<_>>()
            .join("\n");
        let task: Task = serde_json::from_value(serde_json::json!({
            "id": id,
            "title": format!("task-{id}"),
            "assigned": null,
            "state": "Unassigned",
            "revision": 1,
            "lease": 0,
            "attempts": [],
            "result": result,
            "error": null,
            "authority": null,
            "acceptance": format!("verify-{id}"),
            "parent": null,
            "dependencies": [],
        }))
        .unwrap();
        snapshot.tasks.insert(id, task);
    }
    let mut ui = Ui::new(snapshot);
    ui.select_view(crate::View::Tasks).unwrap();
    let window = ui
        .desktop
        .windows()
        .find(|window| {
            ui.desktop.buffer(window.buffer).unwrap().content.kind
                == BufferKind::Tasks
        })
        .unwrap()
        .id;
    ui.focus_window(window).unwrap();
    let area = Rect::new(0, 0, 120, 40);
    prepare(&mut ui, area);
    (ui, window, area)
}

fn inner(ui: &Ui, id: WindowId) -> Rect {
    let placement = ui
        .desktop
        .arrange(ui.last_area)
        .into_iter()
        .find(|placement| placement.window == id)
        .unwrap();
    ui.desktop.window(id).unwrap().content_rect(placement.area)
}

fn selected_point(ui: &Ui, id: WindowId) -> (u16, u16) {
    let window = ui.desktop.window(id).unwrap();
    let inner = inner(ui, id);
    let layouts = ui.wrap_cache.borrow();
    let layout =
        &layouts[&(window.buffer, inner.width, window.viewport.selection)];
    let start = layout.task_selection.as_ref().unwrap().start;
    let row = layout.screen_line(start) as u16 - window.viewport.scroll;
    (inner.x, inner.y + row)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]
    #[test]
    fn long_selected_details_keep_manual_scroll_across_prepare(
        base in 1u64..10000,
        delta in 1i32..120,
    ) {
        let (mut ui, window, area) = fixture(base);
        let height = inner(&ui, window).height;
        prop_assert!(scroll_limit(&ui, window).unwrap() > height);
        ui.scroll_focused(delta);
        let scroll = ui.desktop.window(window).unwrap().viewport.scroll;
        prop_assert!(scroll > 0);
        for _ in 0..3 {
            prepare(&mut ui, area);
            prop_assert_eq!(ui.desktop.window(window).unwrap().viewport.scroll,
                scroll);
        }
        ui.scroll_focused(i32::MAX);
        let tail = ui.desktop.window(window).unwrap().viewport.scroll;
        prepare(&mut ui, area);
        prop_assert_eq!(ui.desktop.window(window).unwrap().viewport.scroll,
            tail);
        prop_assert!(tail > height);
        ui.navigate(1);
        prepare(&mut ui, area);
        let (x, y) = selected_point(&ui, window);
        prop_assert_eq!(task_at(&ui, window, x, y), Some(base + 1));
    }

    #[test]
    fn cached_selection_requires_matching_displayed_frame_before_hit(
        base in 1u64..10000,
    ) {
        let (mut ui, window, area) = fixture(base);
        ui.navigate(1);
        prepare(&mut ui, area);
        let (x, y) = selected_point(&ui, window);
        prop_assert_eq!(task_at(&ui, window, x, y), Some(base + 1));
        ui.navigate(-1);
        prop_assert_eq!(task_at(&ui, window, x, y), None);
        ui.click(x, y).unwrap();
        prop_assert_eq!(ui.task().unwrap().id, base);
        prepare(&mut ui, area);
        let (x, y) = selected_point(&ui, window);
        prop_assert_eq!(task_at(&ui, window, x, y), Some(base));
        ui.desktop.viewport_mut(window).unwrap().horizontal = 1;
        prop_assert_eq!(task_at(&ui, window, x, y), None);
        ui.desktop.viewport_mut(window).unwrap().horizontal = 0;
        ui.scroll_focused(1);
        prop_assert_eq!(task_at(&ui, window, x, y), None);
        prepare(&mut ui, area);
        let inner = inner(&ui, window);
        ui.last_area.width -= 1;
        prop_assert_eq!(task_at(&ui, window, inner.x, inner.y), None);
    }
}
