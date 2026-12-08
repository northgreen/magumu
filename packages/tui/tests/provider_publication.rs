//! 2026：已激活候选的发现槽发布必须刷新画面，不依赖fiber生命周期变化
use composition_compat::component_interface;
use composition_core::{DiscoveryChange, RealmId, View};
use composition_host::Application;
use magumu_run_controller::{
    DemoModel, Journal, Model, Tools, start_in_application,
};
use magumu_session_api::*;
use magumu_tui::{
    Bindings,
    components::{DesktopSession, InputAction},
};
use ratatui::{Terminal, backend::TestBackend};
use std::{collections::BTreeMap, rc::Rc, time::Duration};

#[derive(composition_host::Component)]
struct PublishedRenderer {}

#[component_interface(namespace = "ui", name = "diagram_renderer", version = 1)]
impl PublishedRenderer {
    pub fn render(
        &self,
        request: magumu_tui::diagram::Request,
    ) -> composition_compat::Result<magumu_tui::diagram::Reply> {
        Ok(magumu_tui::diagram::Reply {
            generation: request.generation,
            backend: "publication-test/v1".into(),
            rows: vec![magumu_tui::diagram::Row {
                text: "PUBLISHED_RENDERER".into(),
                group: "diagram.text".into(),
            }],
            columns: 18,
            source_detail: false,
            failure: None,
            diagnostic: String::new(),
        })
    }
}

async fn screen(desktop: &DesktopSession) -> String {
    desktop
        .dispatch(InputAction::Prepare {
            width: 120,
            height: 40,
        })
        .await
        .unwrap();
    let mut terminal = Terminal::new(TestBackend::new(120, 40)).unwrap();
    terminal.draw(|frame| desktop.draw(frame)).unwrap();
    let buffer = terminal.backend().buffer();
    (0..40)
        .map(|y| {
            (0..120)
                .map(|x| buffer[(x, y)].symbol())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[tokio::test]
async fn discovery_only_publication_refreshes_prepared_diagrams() {
    tokio::task::LocalSet::new().run_until(verify()).await;
}

async fn verify() {
    let app = Application::new();
    let magumu_run_controller::StartedSession {
        client,
        runtime: _runtime,
    } = start_in_application(
        app.clone(),
        magumu_run_controller::AgentSettings::demo(),
        BTreeMap::from([("demo".into(), Rc::new(DemoModel) as Rc<dyn Model>)]),
        Tools::in_application(app.clone()),
        Journal::memory(),
        Snapshot::default(),
    )
    .unwrap();
    let directory = tempfile::tempdir().unwrap();
    let agent = client
        .command(Command::CreateAgent {
            name: "发布监视".into(),
            role: "reviewer".into(),
            model: "demo".into(),
            workspace: directory.path().into(),
        })
        .await
        .unwrap();
    let desktop = DesktopSession::mount(&client, Bindings::default())
        .await
        .unwrap();
    // 先形成无renderer的稳定缓存；本回归不依赖worker或模型HTTP。
    let old = app.provider(magumu_tui::diagram::INTERFACE).await.unwrap();
    app.retire(old.unwrap().fiber).await.unwrap();
    let mut snapshot = client.snapshot().await.unwrap();
    let session = snapshot.agents[&agent].session;
    snapshot.sessions.get_mut(&session).unwrap().messages =
        vec![Message::text(
            "assistant",
            "```mermaid\nflowchart LR\n A[Unpublished] --> B[Source]\n```\n",
        )];
    desktop
        .dispatch(InputAction::Snapshot(Box::new(snapshot)))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(350)).await;
    assert!(screen(&desktop).await.contains("flowchart LR"));

    let key = app
        .interfaces()
        .service_key(magumu_tui::diagram::INTERFACE)
        .unwrap();
    let staging = View::default()
        .isolate_service(key, RealmId::new())
        .stage_publication(vec![]);
    let scope = app
        .scope_view("renderer.candidate", vec![], staging.clone())
        .await
        .unwrap();
    let renderer = app
        .install_in::<PublishedRenderer>(
            &scope.context(),
            PublishedRendererInputs {},
        )
        .await
        .unwrap();
    // 让监视器先观察已Active但未发布的候选，不能靠激活事件碰巧刷新。
    tokio::time::sleep(Duration::from_millis(350)).await;
    let hidden = screen(&desktop).await;
    assert!(hidden.contains("flowchart LR"), "{hidden}");
    assert!(!hidden.contains("PUBLISHED_RENDERER"), "{hidden}");
    assert!(
        app.provider(magumu_tui::diagram::INTERFACE)
            .await
            .unwrap()
            .is_none()
    );
    let candidate =
        app.runtime().provider(key, staging).await.unwrap().unwrap();
    let before = app.runtime().status().await.unwrap();
    let revision = app.runtime().discovery_revision().await.unwrap();
    app.runtime()
        .cutover(
            revision,
            vec![DiscoveryChange {
                key,
                expected: None,
                candidate,
                view: View::default(),
            }],
        )
        .await
        .unwrap();
    assert_eq!(
        app.provider(magumu_tui::diagram::INTERFACE).await.unwrap(),
        Some(candidate)
    );
    let after = app.runtime().status().await.unwrap();
    let identities = |status: &composition_core::Snapshot| {
        status
            .fibers
            .iter()
            .filter(|fiber| {
                fiber.provided.iter().any(|key| {
                    app.interfaces()
                        .name_for(*key)
                        .is_some_and(|name| name.starts_with("ui."))
                })
            })
            .map(|fiber| {
                (
                    fiber.id,
                    fiber.epoch,
                    fiber.state,
                    fiber.retired,
                    fiber.failed_effect.clone(),
                )
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(identities(&before), identities(&after));

    let refreshed = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let visible = screen(&desktop).await;
            if visible.contains("PUBLISHED_RENDERER") {
                break visible;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await;
    let final_screen = screen(&desktop).await;
    assert!(client.snapshot().await.unwrap().runs.is_empty());
    renderer.retire().await.unwrap();
    scope.close().await.unwrap();
    desktop.close().await.unwrap();
    client.shutdown().await.unwrap();
    app.shutdown().await.unwrap();
    assert_eq!(app.executor().live_endpoints(), 0);
    assert!(
        refreshed.is_ok(),
        "发现槽已发布但画面未刷新：{final_screen}"
    );
    assert!(!refreshed.unwrap().contains("flowchart LR"));
}
