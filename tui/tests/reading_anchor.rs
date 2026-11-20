use composition_compat::Value;
use next_agent::*;
use next_tui::{
    Bindings,
    components::{DesktopSession, InputAction},
};
use serde_json::json;
use std::{collections::BTreeMap, rc::Rc};
fn document(expanded: bool) -> String {
    let header = (0..if expanded { 40 } else { 3 })
        .map(|index| json!({"spans":[{"text":format!("card row {index}")}]}))
        .collect::<Vec<_>>();
    let body = (0..100)
        .map(|index| json!({"spans":[{"text":format!("ANCHOR_{index:03}")}]}))
        .collect::<Vec<_>>();
    json!({"blocks":[{"kind":"card","lines":header,"style":{"background":"blue"}},{"kind":"text","lines":body}]}).to_string()
}
async fn set_document(
    scope: &composition_host::Scope,
    buffer: &composition_compat::Object,
    expanded: bool,
) {
    let revision = scope.call(buffer, "revision", vec![]).await.unwrap();
    scope
        .call(
            buffer,
            "document",
            vec![revision, Value::String(document(expanded))],
        )
        .await
        .unwrap();
}
async fn first_visible(desktop: &DesktopSession, width: u16) -> String {
    desktop
        .dispatch(InputAction::Prepare { width, height: 50 })
        .await
        .unwrap();
    let mut terminal =
        ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, 50)).unwrap();
    terminal.draw(|frame| desktop.draw(frame)).unwrap();
    let cells = terminal.backend().buffer();
    (0..50)
        .map(|row| {
            (0..width)
                .map(|column| cells[(column, row)].symbol())
                .collect::<String>()
        })
        .find_map(|line| {
            line.find("ANCHOR_")
                .map(|index| line[index..index + 10].to_owned())
        })
        .expect("reader marker must be visible")
}
#[tokio::test]
async fn expanding_a_card_above_reader_and_resizing_preserve_the_same_reading_block() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = Application::new();
            let client = start_in_application(
                app.clone(),
                Config::demo(),
                BTreeMap::from([("demo".into(), Rc::new(DemoModel) as Rc<dyn Model>)]),
                Tools::in_application(app.clone()),
                Journal::memory(),
                Snapshot::default(),
            )
            .unwrap();
            let desktop = DesktopSession::mount(&client, Bindings::default())
                .await
                .unwrap();
            let scope = app
                .scope_root("anchor.test", vec!["ui.desktop/v1".into()])
                .await
                .unwrap();
            let service = scope.require("ui.desktop/v1").await.unwrap();
            let Value::Object(buffer) = scope
                .call(
                    &service,
                    "attach",
                    vec![
                        Value::String("anchor.panel".into()),
                        Value::String("anchor panel".into()),
                    ],
                )
                .await
                .unwrap()
            else {
                panic!("Buffer required")
            };
            set_document(&scope, &buffer, false).await;
            let Value::Object(window) = scope
                .call(&buffer, "window", vec![Value::Bool(false)])
                .await
                .unwrap()
            else {
                panic!("Window required")
            };
            scope.call(&window, "focus", vec![]).await.unwrap();
            first_visible(&desktop, 120).await;
            let Value::String(viewport) = scope.call(&window, "viewport", vec![]).await.unwrap()
            else {
                panic!("viewport JSON required")
            };
            let mut viewport: serde_json::Value = serde_json::from_str(&viewport).unwrap();
            viewport["scroll"] = json!(30);
            viewport["follow"] = json!(false);
            scope
                .call(
                    &window,
                    "set_viewport",
                    vec![Value::String(viewport.to_string())],
                )
                .await
                .unwrap();
            let before = first_visible(&desktop, 120).await;
            set_document(&scope, &buffer, true).await;
            assert_eq!(
                first_visible(&desktop, 120).await,
                before,
                "a taller result above the reader must not move the reading position"
            );
            assert_eq!(
                first_visible(&desktop, 80).await,
                before,
                "width-specific layout must restore the same block anchor"
            );
            let Value::String(viewport) = scope.call(&window, "viewport", vec![]).await.unwrap()
            else {
                panic!("viewport JSON required")
            };
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(&viewport).unwrap()["follow"],
                false
            );
            scope.close().await.unwrap();
            desktop.close().await.unwrap();
            client.shutdown().await.unwrap();
            app.shutdown().await.unwrap();
        })
        .await
}
