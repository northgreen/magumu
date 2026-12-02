use super::fixture::{Fixture, positions};
use magumu_tui::{
    components::{
        BufferClient, DesktopClient, Document, DocumentItem, WindowClient,
        appearance::ThemeSettings,
    },
    scene::highlight::ColorMode,
};
use ratatui::{buffer::Buffer, style::Color};

#[tokio::test]
async fn shared_buffer_selection_and_borders_follow_each_windows_focus_at_paint()
 {
    let _serial = super::fixture::SERIAL.lock().await;
    tokio::task::LocalSet::new().run_until(check_focus()).await;
}
async fn check_focus() {
    let fixture = Fixture::mount().await;
    let appearance = fixture.desktop.appearance().unwrap();
    appearance
        .configure(
            appearance.theme().revision,
            ThemeSettings {
                theme: "mocha".into(),
                color_mode: ColorMode::Truecolor,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let caller = fixture
        .app
        .scope_root("focus.content", vec!["ui.desktop/v3".into()])
        .await
        .unwrap();
    let context = caller.context();
    let desktop = DesktopClient::new(
        caller.require("ui.desktop/v3").await.unwrap(),
        context.clone(),
    )
    .unwrap();
    let handle = desktop
        .attach("focus.example".into(), "FOCUS_PANEL".into())
        .await
        .unwrap();
    let buffer = BufferClient::new(handle.object, context.clone()).unwrap();
    buffer
        .document(
            buffer.revision().await.unwrap(),
            Document {
                items: vec![DocumentItem {
                    text: "FOCUS_MARKER".into(),
                    ..Default::default()
                }],
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let first = buffer.window(false).await.unwrap();
    let first = WindowClient::new(first.object, context.clone()).unwrap();
    let second = buffer.window(false).await.unwrap();
    let second = WindowClient::new(second.object, context).unwrap();
    first.focus().await.unwrap();
    assert_focus_cells(&fixture.frame().await);
    second.focus().await.unwrap();
    assert_focus_cells(&fixture.frame().await);
    caller.close().await.unwrap();
    fixture.close().await;
}
fn assert_focus_cells(cells: &Buffer) {
    let selected = positions(cells, "FOCUS_MARKER");
    assert_eq!(selected.len(), 2);
    let colors = selected
        .iter()
        .map(|position| cells[*position].bg)
        .collect::<Vec<_>>();
    assert!(colors.contains(&Color::Rgb(88, 91, 112)));
    assert!(colors.contains(&Color::Rgb(49, 50, 68)));
    let titles = positions(cells, "FOCUS_PANEL");
    assert_eq!(titles.len(), 2);
    let colors = titles
        .iter()
        .map(|position| cells[*position].fg)
        .collect::<Vec<_>>();
    assert!(colors.contains(&Color::Rgb(180, 190, 254)));
    assert!(colors.contains(&Color::Rgb(108, 112, 134)));
}
