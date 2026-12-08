use composition_compat::{ComponentValue, Value};
use composition_host::Application;
use magumu_run_controller::{
    DemoModel, Journal, Model, Tools, start_in_application,
};
use magumu_session_api::*;
use magumu_tui::components::{
    Document, DocumentBlock, DocumentLine, DocumentSpan, DocumentStyle,
};
use magumu_tui::framework::Viewport;
use magumu_tui::{
    Bindings,
    components::{DesktopSession, InputAction},
};
use std::{collections::BTreeMap, rc::Rc};
fn document(expanded: bool) -> Document {
    let line = |text| DocumentLine {
        spans: vec![DocumentSpan {
            text,
            ..Default::default()
        }],
        ..Default::default()
    };
    let header = (0..if expanded { 40 } else { 3 })
        .map(|index| line(format!("card row {index}")))
        .collect::<Vec<_>>();
    let body = (0..100)
        .map(|index| line(format!("ANCHOR_{index:03}")))
        .collect::<Vec<_>>();
    Document {
        blocks: vec![
            DocumentBlock::Card {
                lines: header,
                blocks: vec![],
                style: DocumentStyle {
                    groups: vec!["tool.surface".into()],
                    ..Default::default()
                },
                padding: 1,
            },
            DocumentBlock::Text { lines: body },
        ],
        ..Default::default()
    }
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
            vec![revision, document(expanded).into_value().unwrap()],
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
        ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, 50))
            .unwrap();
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
async fn expanding_a_card_above_reader_and_resizing_preserve_the_same_reading_block()
 {
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = Application::new();
            let magumu_run_controller::StartedSession { client, runtime: _runtime } = start_in_application(app.clone(),
            magumu_run_controller::AgentSettings::demo(),
            BTreeMap::from([("demo".into(), Rc::new(DemoModel) as Rc<dyn Model>)]),
            Tools::in_application(app.clone()),
            Journal::memory(),
            Snapshot::default(),).unwrap();
            let desktop = DesktopSession::mount(&client, Bindings::default())
                .await
                .unwrap();
            let scope = app
                .scope_root("anchor.test", vec!["ui.desktop/v3".into()])
                .await
                .unwrap();
            let service = scope.require("ui.desktop/v3").await.unwrap();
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
            let viewport = scope.call(&window, "viewport", vec![]).await.unwrap();
            let mut viewport = Viewport::from_value(viewport).unwrap();
            viewport.scroll = 30;
            viewport.follow = false;
            scope
                .call(
                    &window,
                    "set_viewport",
                    vec![viewport.into_value().unwrap()],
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
            let viewport = scope.call(&window, "viewport", vec![]).await.unwrap();
            assert!(!Viewport::from_value(viewport).unwrap().follow);
            scope.close().await.unwrap();
            desktop.close().await.unwrap();
            client.shutdown().await.unwrap();
            app.shutdown().await.unwrap();
        })
        .await
}
