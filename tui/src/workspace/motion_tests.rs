//! resize间隙与动画重绘的确定性回归，直接读取私有运动票据。
use super::*;
use ratatui::layout::Rect;

fn document() -> (Ui, crate::framework::WindowId) {
    let mut ui = Ui::new(Default::default());
    let mut content = AppBuffer::extension();
    content.lines = (0..300)
        .map(|i| crate::scene::text::Line::raw(format!("LINE_{i:03} 中文")))
        .collect();
    let buffer = ui.desktop.create_buffer("motion", content);
    let window = ui.desktop.focused().unwrap();
    ui.bind_window(window, buffer).unwrap();
    crate::prepare(&mut ui, Rect::new(0, 0, 120, 35));
    ui.scroll_focused(i32::MIN);
    (ui, window)
}

#[test]
fn wheel_is_immediate_reversible_and_has_no_animation_tail() {
    let (mut ui, window) = document();
    let (x, y) = wheel_point(&ui, window);
    for expected in [3, 6, 9, 12] {
        ui.scroll_at(x, y, 3);
        assert_eq!(ui.viewport().scroll, expected);
        assert!(!ui.scroll_active());
    }
    ui.scroll_at(x, y, -3);
    assert_eq!(ui.viewport().scroll, 9);
    assert!(!ui.advance_scroll(
        std::time::Instant::now() + std::time::Duration::from_secs(1)
    ));
    assert_eq!(ui.viewport().scroll, 9);
}

#[test]
fn wheel_cancels_page_target_without_jumping_to_it() {
    let (mut ui, window) = document();
    let (x, y) = wheel_point(&ui, window);
    ui.scroll_focused(30);
    ui.scroll_page(60);
    assert!(ui.scroll_active());
    ui.scroll_at(x, y, -3);
    assert_eq!(ui.viewport().scroll, 27);
    assert!(!ui.scroll_active());
}

fn wheel_point(ui: &Ui, window: crate::framework::WindowId) -> (u16, u16) {
    let placement = ui
        .desktop
        .arrange(ui.last_area)
        .into_iter()
        .find(|placement| placement.window == window)
        .unwrap();
    let area = ui
        .desktop
        .window(window)
        .unwrap()
        .content_rect(placement.area);
    (area.x, area.y)
}
#[test]
fn input_during_resize_keeps_last_successful_coordinate_space() {
    let (mut ui, window) = document();
    let buffer = ui.desktop.window(window).unwrap().buffer;
    ui.scroll_page(40);
    // 终端已改尺寸而新布局尚未提交，目标继续在旧索引上累加。
    ui.last_area = Rect::new(0, 0, 80, 35);
    ui.scroll_page(20);
    assert_eq!(ui.scroll_motions[&(window, buffer, None)].motion.target, 60);
    crate::prepare(&mut ui, Rect::new(0, 0, 80, 35));
    let now = std::time::Instant::now();
    for frame in 1..100 {
        ui.advance_scroll(now + std::time::Duration::from_millis(frame * 33));
    }
    assert_eq!(ui.viewport().scroll, 60);
    assert!(!ui.scroll_active());
}

#[test]
fn returning_to_cached_width_preserves_scroll_target_source() {
    let (mut ui, window) = document();
    let buffer = ui.desktop.window(window).unwrap().buffer;
    let content = &mut ui.desktop.buffer_mut(buffer).unwrap().content;
    content.lines = (0..300)
        .map(|i| {
            crate::scene::text::Line::raw(format!(
                "LINE_{i:03} {}",
                "a".repeat(92)
            ))
        })
        .collect();
    ui.desktop.buffer_mut(buffer).unwrap().revision += 1;
    crate::prepare(&mut ui, Rect::new(0, 0, 120, 35));
    ui.scroll_focused(i32::MIN);
    ui.scroll_page(40);
    let target = ui.scroll_motions[&(window, buffer, None)].motion.target;

    // 窄布局建立新索引，回到宽布局时直接命中已有缓存。
    crate::prepare(&mut ui, Rect::new(0, 0, 80, 35));
    assert!(ui.scroll_motions[&(window, buffer, None)].motion.target > target);
    crate::prepare(&mut ui, Rect::new(0, 0, 120, 35));
    assert_eq!(
        ui.scroll_motions[&(window, buffer, None)].motion.target,
        target
    );

    let now = std::time::Instant::now();
    for frame in 1..100 {
        ui.advance_scroll(now + std::time::Duration::from_millis(frame * 33));
    }
    assert_eq!(u32::from(ui.viewport().scroll), target);
    assert!(!ui.scroll_active());
}
