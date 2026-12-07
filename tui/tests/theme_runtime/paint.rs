use super::fixture::{Fixture, cell, positions};
use magumu_tui::{
    components::{
        DesktopSnapshot,
        appearance::{Appearance, ThemeSettings},
    },
    scene::{
        highlight::{Assignment, ColorMode},
        statistics,
    },
};
use ratatui::style::Color;
use std::time::Duration;

#[tokio::test]
async fn builtin_selection_and_overrides_repaint_cells_without_any_content_work()
 {
    let _serial = super::fixture::SERIAL.lock().await;
    tokio::task::LocalSet::new()
        .run_until(check_paint_only())
        .await;
}
async fn check_paint_only() {
    let fixture = Fixture::mount().await;
    fixture.history().await;
    let appearance = fixture.desktop.appearance().unwrap();
    let settings = ThemeSettings {
        theme: "mocha".into(),
        color_mode: ColorMode::Truecolor,
        ..Default::default()
    };
    appearance
        .configure(appearance.theme().revision, settings.clone())
        .await
        .unwrap();
    wait_for_vcs(&fixture).await;
    let baseline = fixture.desktop.inspect().await.unwrap();
    compare_flavors(&fixture, &appearance, &baseline).await;
    compare_modes(&fixture, &appearance, settings).await;
    fixture.close().await;
}
async fn wait_for_vcs(fixture: &Fixture) {
    let mut changes = fixture.desktop.subscribe();
    // VCS 首次后台采样会改写状态栏正文；先观察终态，再隔离纯配色增量。
    tokio::time::timeout(Duration::from_secs(4), async {
        loop {
            changes.borrow_and_update();
            let cells = fixture.frame().await;
            if !positions(&cells, "无仓库").is_empty()
                || !positions(&cells, "VCS 查询失败").is_empty()
            {
                break;
            }
            changes.changed().await.unwrap();
        }
    })
    .await
    .expect("主题计数基线前，VCS 首次采样须完成并显示终态");
}
async fn compare_flavors(
    fixture: &Fixture,
    appearance: &Appearance,
    baseline: &DesktopSnapshot,
) {
    for name in ["latte", "frappe", "macchiato", "mocha", "legacy"] {
        let before = statistics::snapshot();
        appearance
            .select(appearance.theme().revision, name)
            .await
            .unwrap();
        let cells = fixture.frame().await;
        for (text, group) in [
            ("THEME_HEADING", "markdown.heading"),
            ("fn main", "syntax.keyword"),
        ] {
            assert_eq!(
                cell(&cells, text).fg,
                appearance.theme().style(group).fg.unwrap()
            );
        }
        let after = statistics::snapshot();
        assert_eq!(
            (after.content, after.markdown, after.highlight, after.layout),
            (
                before.content,
                before.markdown,
                before.highlight,
                before.layout
            )
        );
        assert!(after.paint > before.paint);
        assert_retained(baseline, &fixture.desktop.inspect().await.unwrap());
    }
}
fn assert_retained(baseline: &DesktopSnapshot, current: &DesktopSnapshot) {
    for buffer in &baseline.buffers {
        let new = current
            .buffers
            .iter()
            .find(|new| new.id == buffer.id)
            .unwrap();
        assert_eq!(new.revision, buffer.revision, "{}", buffer.title);
        assert_eq!(new.text, buffer.text);
    }
    for window in &baseline.windows {
        let new = current
            .windows
            .iter()
            .find(|new| new.id == window.id)
            .unwrap();
        assert_eq!(new.document, window.document);
    }
}
async fn compare_modes(
    fixture: &Fixture,
    appearance: &Appearance,
    mut settings: ThemeSettings,
) {
    settings
        .overrides
        .palette
        .insert("red".into(), "#112233".into());
    settings.overrides.groups.insert(
        "markdown.heading".into(),
        Assignment::Link {
            group: "diagnostic.error".into(),
        },
    );
    for mode in [
        ColorMode::Truecolor,
        ColorMode::Ansi256,
        ColorMode::Ansi16,
        ColorMode::Mono,
    ] {
        settings.color_mode = mode;
        let before = statistics::snapshot();
        appearance
            .configure(appearance.theme().revision, settings.clone())
            .await
            .unwrap();
        let cells = fixture.frame().await;
        let heading = cell(&cells, "THEME_HEADING");
        if mode == ColorMode::Truecolor {
            assert_eq!(heading.fg, Color::Rgb(17, 34, 51));
        }
        if mode == ColorMode::Mono {
            assert_eq!(heading.fg, Color::Reset);
        }
        let after = statistics::snapshot();
        assert_eq!(
            (after.content, after.markdown, after.highlight, after.layout),
            (
                before.content,
                before.markdown,
                before.highlight,
                before.layout
            )
        );
    }
    let valid = appearance.theme();
    settings.overrides.groups.insert(
        "markdown.heading".into(),
        Assignment::Link {
            group: "missing".into(),
        },
    );
    assert!(
        appearance
            .configure(valid.revision, settings)
            .await
            .is_err()
    );
    assert!(std::sync::Arc::ptr_eq(&valid, &appearance.theme()));
}
