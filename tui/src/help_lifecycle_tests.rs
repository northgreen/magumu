use crate::Ui;

#[test]
fn help_reopens_after_its_weak_buffer_index_expires() {
    let mut ui = Ui::new(Default::default());
    let mut previous = None;
    for _ in 0..3 {
        ui.help_lines(250, "help lifecycle", vec!["help body".into()])
            .unwrap();
        let window = ui.desktop.focused().unwrap();
        let buffer = ui.desktop.window(window).unwrap().buffer;
        assert_ne!(Some(buffer), previous);
        assert!(ui.desktop.buffer(buffer).is_some());
        ui.close_window(window).unwrap();
        assert!(ui.desktop.buffer(buffer).is_none());
        assert!(ui.desktop.window(window).is_none());
        assert!(ui.desktop.take_closed_buffer_views().contains(&buffer));
        assert!(ui.desktop.take_closed_buffer_views().is_empty());
        previous = Some(buffer);
    }
}
