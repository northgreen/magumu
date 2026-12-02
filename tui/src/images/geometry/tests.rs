use super::*;
use crate::{framework::*, state::Pane, workspace::AppBuffer};

fn image() -> ImageRef {
    ImageRef {
        digest: "a".repeat(64),
        mime: "image/png".into(),
        width: 20,
        height: 20,
        bytes: 80,
        source: "fixture".into(),
    }
}

#[test]
fn split_resize_and_dim_overlay_never_cross_window_boundaries() {
    let mut ui = Ui::empty(Default::default());
    let mut content = AppBuffer::extension();
    content.pane = Some(Pane {
        attachments: vec![image()],
        ..Default::default()
    });
    let buffer = ui.desktop.create_buffer("images", content);
    let tab = ui.desktop.create_tab("images");
    let first = ui.desktop.add_tiled(tab, buffer, true).unwrap();
    ui.desktop
        .split(first, Axis::Horizontal, SplitSize::Percent(50))
        .unwrap();
    for area in [Rect::new(0, 0, 120, 40), Rect::new(0, 0, 80, 24)] {
        let places = visible(&ui, area);
        assert_eq!(places.len(), 2);
        assert!(places[0].area.intersection(places[1].area).is_empty());
        for place in ui.desktop.arrange(area) {
            let inner = ui
                .desktop
                .window(place.window)
                .unwrap()
                .content_rect(place.area);
            let picture = places
                .iter()
                .find(|p| p.area.intersection(inner) == p.area)
                .unwrap();
            assert!(
                editor_text(inner, true)
                    .intersection(picture.area)
                    .is_empty()
            );
        }
        let empty = ui.desktop.create_buffer("popup", AppBuffer::extension());
        let popup = ui
            .desktop
            .open_float(tab, empty, FloatPlacement::default(), true)
            .unwrap();
        ui.desktop
            .set_window_options(
                popup,
                WindowOptions {
                    backdrop: Backdrop::Dim,
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(visible(&ui, area).is_empty());
        ui.desktop.close_window(popup).unwrap();
        assert_eq!(visible(&ui, area).len(), 2);
    }
}

#[test]
fn document_picture_uses_exact_wrapped_rows_and_partial_scroll_falls_back() {
    let mut ui = Ui::empty(Default::default());
    let mut content = AppBuffer::extension();
    content.blocks =
        crate::images::content_blocks(&[magumu_agent::ContentBlock::Image {
            image: image(),
        }]);
    let buffer = ui.desktop.create_buffer("picture", content);
    let tab = ui.desktop.create_tab("pictures");
    let window = ui.desktop.add_tiled(tab, buffer, true).unwrap();
    let area = Rect::new(0, 0, 100, 30);
    crate::render::prepare(&mut ui, area);
    assert_eq!(visible(&ui, area).len(), 1);
    ui.desktop.viewport_mut(window).unwrap().scroll = 2;
    assert!(visible(&ui, area).is_empty());
    ui.desktop.close_window(window).unwrap();
    assert!(visible(&ui, area).is_empty());
}
